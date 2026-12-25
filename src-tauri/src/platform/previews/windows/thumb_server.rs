use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use windows::{
    core::{implement, Error, IUnknown, Interface, Ref, Result, BOOL, GUID},
    Win32::{
        Foundation::{CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_POINTER},
        Graphics::Gdi::HBITMAP,
        System::Com::{
            CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject, CoUninitialize,
            IClassFactory, IClassFactory_Impl, IStream, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED,
            REGCLS_MULTIPLEUSE, STATFLAG_NONAME, STATSTG,
        },
        UI::Shell::{
            IThumbnailProvider, IThumbnailProvider_Impl,
            PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl},
            WTSAT_ARGB, WTSAT_UNKNOWN, WTS_ALPHATYPE,
        },
    },
};

use super::super::thumb_decoders::{decode_first_frame, DecodedThumbnail, MAX_ENCODED_BYTES};
use super::{
    bitmap::Bitmap,
    log::{log_error, log_event},
    IMAGE_THUMBNAIL_CLSID,
};

const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_STORED_BYTES: usize = 256 * 1024 * 1024;
const MIN_CONCURRENT_DECODES: usize = 2;
const MAX_CONCURRENT_DECODES: usize = 4;
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

static STORED_BYTES: AtomicUsize = AtomicUsize::new(0);
static IDLE_GATE: IdleGate = IdleGate::new();

#[derive(Default)]
struct IdleState {
    active_objects: usize,
    server_locks: usize,
    activity: u64,
}

struct IdleGate {
    state: Mutex<IdleState>,
    changed: Condvar,
}

impl IdleGate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(IdleState {
                active_objects: 0,
                server_locks: 0,
                activity: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn on_object_created(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active_objects += 1;
        state.activity = state.activity.wrapping_add(1);
        self.changed.notify_all();
    }

    fn on_object_dropped(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active_objects = state.active_objects.saturating_sub(1);
        state.activity = state.activity.wrapping_add(1);
        if state.active_objects == 0 && state.server_locks == 0 {
            self.changed.notify_all();
        }
    }

    fn on_lock_server(&self, lock: bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if lock {
            state.server_locks += 1;
        } else {
            state.server_locks = state.server_locks.saturating_sub(1);
        }
        state.activity = state.activity.wrapping_add(1);
        self.changed.notify_all();
    }

    fn wait_until_idle(&self, timeout: Duration) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut idle_since: Option<Instant> = None;
        loop {
            if state.active_objects > 0 || state.server_locks > 0 {
                idle_since = None;
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                continue;
            }
            let start = *idle_since.get_or_insert_with(Instant::now);
            let Some(remaining) = timeout.checked_sub(start.elapsed()) else {
                break;
            };
            let activity = state.activity;
            let (next, _) = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            if state.activity != activity {
                idle_since = None;
            }
        }
    }
}

struct DecodeSemaphore {
    available: Mutex<usize>,
    ready: Condvar,
}

struct DecodePermit<'a> {
    semaphore: &'a DecodeSemaphore,
}

impl DecodeSemaphore {
    fn new(permits: usize) -> Self {
        Self {
            available: Mutex::new(permits.max(1)),
            ready: Condvar::new(),
        }
    }

    fn acquire(&self) -> DecodePermit<'_> {
        let mut available = self
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *available == 0 {
            available = self
                .ready
                .wait(available)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *available -= 1;
        DecodePermit { semaphore: self }
    }
}

impl Drop for DecodePermit<'_> {
    fn drop(&mut self) {
        let mut available = self
            .semaphore
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *available += 1;
        self.semaphore.ready.notify_one();
    }
}

fn default_decode_permits() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get().clamp(MIN_CONCURRENT_DECODES, MAX_CONCURRENT_DECODES))
        .unwrap_or(MIN_CONCURRENT_DECODES)
}

fn decode_semaphore() -> &'static DecodeSemaphore {
    static SEMAPHORE: OnceLock<DecodeSemaphore> = OnceLock::new();
    SEMAPHORE.get_or_init(|| DecodeSemaphore::new(default_decode_permits()))
}

#[derive(Default)]
struct EncodedImage(Vec<u8>);

impl Drop for EncodedImage {
    fn drop(&mut self) {
        STORED_BYTES.fetch_sub(self.0.len(), Ordering::AcqRel);
    }
}

enum StreamState {
    Empty,
    Reading,
    Ready(Arc<EncodedImage>),
}

pub(super) fn run() -> Result<()> {
    log_event("thumbnail server start");
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let result = run_initialized();
    unsafe { CoUninitialize() };
    result
}

fn run_initialized() -> Result<()> {
    let factory: IClassFactory = ThumbnailClassFactory.into();
    let cookie = unsafe {
        CoRegisterClassObject(
            &IMAGE_THUMBNAIL_CLSID,
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )?
    };
    log_event("thumbnail server registered");
    IDLE_GATE.wait_until_idle(IDLE_TIMEOUT);
    log_event("thumbnail server idle timeout");
    unsafe { CoRevokeClassObject(cookie)? };
    Ok(())
}

#[implement(IClassFactory)]
struct ThumbnailClassFactory;

impl IClassFactory_Impl for ThumbnailClassFactory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        riid: *const GUID,
        result: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if !outer.is_null() {
            return Err(Error::from(CLASS_E_NOAGGREGATION));
        }
        if riid.is_null() || result.is_null() {
            return Err(Error::from(E_POINTER));
        }
        unsafe { *result = std::ptr::null_mut() };
        IDLE_GATE.on_object_created();
        let provider: IUnknown = ThumbnailProvider {
            bytes: Mutex::new(StreamState::Empty),
        }
        .into();
        log_event("thumbnail CreateInstance");
        unsafe { provider.query(riid, result).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        IDLE_GATE.on_lock_server(lock.as_bool());
        Ok(())
    }
}

#[implement(IThumbnailProvider, IInitializeWithStream)]
struct ThumbnailProvider {
    bytes: Mutex<StreamState>,
}

impl Drop for ThumbnailProvider {
    fn drop(&mut self) {
        IDLE_GATE.on_object_dropped();
    }
}

impl IInitializeWithStream_Impl for ThumbnailProvider_Impl {
    fn Initialize(&self, stream: Ref<IStream>, _mode: u32) -> Result<()> {
        let stream = stream.as_ref().ok_or_else(|| Error::from(E_POINTER))?;
        {
            let mut stored = self.bytes.lock().map_err(|_| Error::from(E_FAIL))?;
            if !matches!(*stored, StreamState::Empty) {
                return Err(Error::new(
                    E_FAIL,
                    "Thumbnail provider is already initialized.",
                ));
            }
            *stored = StreamState::Reading;
        }
        // Stream reads can reenter COM. Keep the provider mutex out of those calls.
        let result = read_stream(stream);
        let mut stored = self.bytes.lock().map_err(|_| Error::from(E_FAIL))?;
        match result {
            Ok(bytes) => {
                *stored = StreamState::Ready(Arc::new(bytes));
                Ok(())
            }
            Err(error) => {
                *stored = StreamState::Empty;
                Err(error)
            }
        }
    }
}

fn read_stream(stream: &IStream) -> Result<EncodedImage> {
    let mut stat = STATSTG::default();
    let stat_size = unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }
        .ok()
        .map(|()| stat.cbSize);
    read_stream_with(stat_size, |chunk| {
        let mut read = 0u32;
        unsafe {
            stream
                .Read(
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    Some(&mut read),
                )
                .ok()?
        };
        Ok(read as usize)
    })
}

fn read_stream_with(
    stat_size: Option<u64>,
    mut read_next: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<EncodedImage> {
    let mut bytes = EncodedImage::default();
    if let Some(size) = stat_size {
        if size > MAX_ENCODED_BYTES as u64 {
            return Err(Error::new(
                E_INVALIDARG,
                "Image input exceeds the thumbnail limit.",
            ));
        }
        if size > 0 {
            bytes
                .0
                .try_reserve_exact(size as usize)
                .map_err(|_| Error::new(E_FAIL, "Thumbnail stream memory limit reached."))?;
        }
    }
    let mut chunk = [0u8; STREAM_CHUNK_BYTES];
    loop {
        let read = read_next(&mut chunk)?;
        if read == 0 {
            break;
        }
        if read > chunk.len() || bytes.0.len().saturating_add(read) > MAX_ENCODED_BYTES {
            return Err(Error::new(
                E_INVALIDARG,
                "Image input exceeds the thumbnail limit.",
            ));
        }
        STORED_BYTES
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |total| {
                total
                    .checked_add(read)
                    .filter(|total| *total <= MAX_STORED_BYTES)
            })
            .map_err(|_| Error::new(E_FAIL, "Thumbnail stream memory limit reached."))?;
        bytes.0.extend_from_slice(&chunk[..read]);
    }
    log_event(&format!(
        "thumbnail Initialize stream bytes={}",
        bytes.0.len()
    ));
    Ok(bytes)
}

impl IThumbnailProvider_Impl for ThumbnailProvider_Impl {
    fn GetThumbnail(&self, cx: u32, bitmap: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> Result<()> {
        if bitmap.is_null() || alpha.is_null() {
            return Err(Error::from(E_POINTER));
        }
        unsafe {
            *bitmap = HBITMAP::default();
            *alpha = WTSAT_UNKNOWN;
        }
        let bytes = {
            let stored = self.bytes.lock().map_err(|_| Error::from(E_FAIL))?;
            match &*stored {
                StreamState::Ready(bytes) => Arc::clone(bytes),
                _ => return Err(Error::new(E_FAIL, "No image stream.")),
            }
        };
        let _permit = decode_semaphore().acquire();
        let started = Instant::now();
        let image = decode_first_frame(&bytes.0, cx).map_err(|error| {
            log_error(&format!("thumbnail decode failed cx={cx}: {error}"));
            Error::new(E_FAIL, error)
        })?;
        let (width, height) = (image.width(), image.height());
        let dib = match &image {
            DecodedThumbnail::Straight(rgba) => Bitmap::new(rgba)?,
            DecodedThumbnail::Premultiplied {
                width,
                height,
                rgba,
            } => Bitmap::from_premultiplied_rgba(*width, *height, rgba)?,
        }
        .into_raw();
        log_event(&format!(
            "thumbnail GetThumbnail cx={cx} width={width} height={height} decode_us={}",
            started.elapsed().as_micros()
        ));
        unsafe {
            *bitmap = dib;
            *alpha = WTSAT_ARGB;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../tests/previews_thumb_tests.rs"]
mod tests;
