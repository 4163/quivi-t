use std::{
    collections::VecDeque,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};

pub(super) const MAX_MEDIA_BYTES: u64 = 128 * 1024 * 1024;
const MEDIA_READ_CHUNK_BYTES: usize = 64 * 1024;
const MAX_PENDING_PREVIEWS: usize = 8;

static LOAD_QUEUE: OnceLock<Arc<LoadQueue>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MediaKind {
    Raster(&'static str),
    Svg,
    Ico,
}

impl MediaKind {
    pub(super) fn for_ext(ext: &str) -> Option<Self> {
        if ext.eq_ignore_ascii_case("webp") {
            Some(Self::Raster("image/webp"))
        } else if ext.eq_ignore_ascii_case("apng") {
            Some(Self::Raster("image/png"))
        } else if ext.eq_ignore_ascii_case("avif") {
            Some(Self::Raster("image/avif"))
        } else if ext.eq_ignore_ascii_case("gif") {
            Some(Self::Raster("image/gif"))
        } else if ext.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else if ext.eq_ignore_ascii_case("ico") {
            Some(Self::Ico)
        } else {
            None
        }
    }

    pub(super) fn for_path(path: &Path) -> Option<Self> {
        path.extension()?.to_str().and_then(Self::for_ext)
    }
}

pub(super) fn supports_image_extension(ext: &str) -> bool {
    MediaKind::for_ext(ext).is_some()
}

pub(super) enum Payload {
    Media {
        bytes: Arc<[u8]>,
        mime: &'static str,
        animated: bool,
    },
    Ico(image::RgbaImage),
}

pub(super) struct LoadJob {
    cancelled: AtomicBool,
    result: Mutex<Option<Result<Payload, String>>>,
}

impl LoadJob {
    pub(super) fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            result: Mutex::new(None),
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn take_result(&self) -> Option<Result<Payload, String>> {
        self.result
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }
}

pub(super) struct LoadRequest {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub job: Arc<LoadJob>,
    pub hwnd: isize,
    pub window_id: usize,
    pub load_epoch: usize,
    pub ready_message: u32,
}

struct LoadQueue {
    pending: Mutex<VecDeque<LoadRequest>>,
    wake: Condvar,
}

pub(super) fn queue_media(request: LoadRequest) {
    let queue = LOAD_QUEUE.get_or_init(|| {
        let queue = Arc::new(LoadQueue {
            pending: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        });
        let worker = queue.clone();
        std::thread::spawn(move || loop {
            let request = {
                let mut pending = worker
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                while pending.is_empty() {
                    pending = worker
                        .wake
                        .wait(pending)
                        .unwrap_or_else(|error| error.into_inner());
                }
                pending.pop_front().unwrap()
            };
            if request.job.is_cancelled() {
                continue;
            }
            let result = load_media(&request.path, request.kind, &request.job.cancelled);
            complete_request(request, result);
        });
        queue
    });
    let mut pending = queue
        .pending
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    pending.retain(|request| !request.job.is_cancelled());
    if pending.len() == MAX_PENDING_PREVIEWS {
        drop(pending);
        complete_request(
            request,
            Err("Too many previews are loading. Select this file again.".into()),
        );
        return;
    }
    pending.push_back(request);
    drop(pending);
    queue.wake.notify_one();
}

pub(super) fn complete_request(request: LoadRequest, result: Result<Payload, String>) {
    if request.job.is_cancelled() {
        return;
    }
    {
        let mut slot = request
            .job
            .result
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *slot = Some(result);
    }
    if !request.job.is_cancelled() {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(request.hwnd as _)),
                request.ready_message,
                WPARAM(request.load_epoch),
                LPARAM(request.window_id as isize),
            );
        }
    }
}

pub(super) fn load_media(
    path: &Path,
    kind: MediaKind,
    cancelled: &AtomicBool,
) -> Result<Payload, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let len = file.metadata().map_err(|error| error.to_string())?.len();
    if len > MAX_MEDIA_BYTES {
        return Err("Image exceeds the preview size limit.".into());
    }
    let mut bytes = Vec::with_capacity(len.min(MAX_MEDIA_BYTES) as usize);
    let mut file = file.take(MAX_MEDIA_BYTES + 1);
    let mut chunk = [0u8; MEDIA_READ_CHUNK_BYTES];
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("Preview cancelled.".into());
        }
        let count = file.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    if bytes.len() as u64 > MAX_MEDIA_BYTES {
        return Err("Image exceeds the preview size limit.".into());
    }
    match kind {
        MediaKind::Ico => crate::ico::ico_spritesheet_from_bytes(&bytes).map(Payload::Ico),
        MediaKind::Svg => Ok(Payload::Media {
            bytes: bytes.into(),
            mime: "image/svg+xml",
            animated: false,
        }),
        MediaKind::Raster(mime) => {
            let animated = crate::formats::check_animation_status(&bytes).is_animated;
            Ok(Payload::Media {
                bytes: bytes.into(),
                mime,
                animated,
            })
        }
    }
}
