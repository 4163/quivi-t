use crate::models::DropPayload;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, MutexGuard, OnceLock, WaitTimeoutResult,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(super) const CAPTURE_LIFETIME: Duration = Duration::from_secs(120);
pub(super) const SOURCE_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) struct Registry {
    pub(super) enabled: bool,
    pub(super) installed: bool,
    pub(super) worker_running: bool,
    pub(super) shutdown: bool,
    pub(super) watchdog_running: bool,
    pub(super) pending: Option<Pending>,
}

impl Registry {
    pub(super) fn new() -> Self {
        Self {
            enabled: false,
            installed: false,
            worker_running: false,
            shutdown: false,
            watchdog_running: false,
            pending: None,
        }
    }

    pub(super) fn next_expiry_delay(
        &self,
        source_timeout: Duration,
        capture_lifetime: Duration,
    ) -> Option<Duration> {
        self.pending
            .as_ref()?
            .remaining_timeout(self.worker_running, source_timeout, capture_lifetime)
    }
}

pub(super) struct RegistrySync {
    mutex: Mutex<Registry>,
    condvar: Condvar,
}

impl RegistrySync {
    pub(super) fn new() -> Self {
        Self {
            mutex: Mutex::new(Registry::new()),
            condvar: Condvar::new(),
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Registry> {
        self.mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn wait<'a>(&self, guard: MutexGuard<'a, Registry>) -> MutexGuard<'a, Registry> {
        self.condvar.wait(guard).unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn wait_timeout<'a>(
        &self,
        guard: MutexGuard<'a, Registry>,
        dur: Duration,
    ) -> (MutexGuard<'a, Registry>, WaitTimeoutResult) {
        self.condvar
            .wait_timeout(guard, dur)
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn notify_all(&self) {
        self.condvar.notify_all();
    }

    pub(super) fn abort_drop(&self, id: &str) {
        let mut state = self.lock();
        if state.pending.as_ref().is_some_and(|p| p.id == id) {
            if let Some(pending) = state.pending.take() {
                pending.cancelled.store(true, Ordering::SeqCst);
            }
        }
        state.worker_running = false;
        self.notify_all();
    }
}

pub(super) struct Pending {
    pub(super) id: String,
    pub(super) created: Instant,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) payload: Option<Payload>,
    pub(super) consuming: bool,
    pub(super) acknowledged: bool,
}

impl Pending {
    pub(super) fn remaining_timeout(
        &self,
        worker_running: bool,
        source_timeout: Duration,
        capture_lifetime: Duration,
    ) -> Option<Duration> {
        let timeout = if worker_running {
            source_timeout
        } else if !self.acknowledged {
            capture_lifetime
        } else {
            return None;
        };
        Some(timeout.saturating_sub(self.created.elapsed()))
    }

    #[cfg(test)]
    pub(super) fn expired(&self, worker_running: bool) -> bool {
        self.remaining_timeout(worker_running, SOURCE_TIMEOUT, CAPTURE_LIFETIME)
            .is_some_and(|remaining| remaining.is_zero())
    }
}

pub(super) enum Payload {
    Path(String),
    Url(String),
    Capture(Capture),
}

pub struct Capture {
    pub path: PathBuf,
    pub dib: bool,
}

impl Drop for Capture {
    fn drop(&mut self) {
        for path in [
            &self.path,
            &self.path.with_extension("png"),
            &self.path.with_extension("svg"),
        ] {
            let _ = fs::remove_file(path);
        }
    }
}

pub struct CaptureLease {
    pub capture: Capture,
    pub cancelled: Arc<AtomicBool>,
    id: String,
}

impl Drop for CaptureLease {
    fn drop(&mut self) {
        release(&self.id);
    }
}

pub(super) fn registry() -> &'static RegistrySync {
    static STATE: OnceLock<RegistrySync> = OnceLock::new();
    STATE.get_or_init(RegistrySync::new)
}

fn watchdog_slot() -> &'static Mutex<Option<JoinHandle<()>>> {
    static HANDLE: OnceLock<Mutex<Option<JoinHandle<()>>>> = OnceLock::new();
    HANDLE.get_or_init(|| Mutex::new(None))
}

struct WatchdogExitGuard<'a>(&'a RegistrySync);

impl Drop for WatchdogExitGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.watchdog_running = false;
        self.0.notify_all();
    }
}

pub(super) fn run_watchdog_with(
    sync: &RegistrySync,
    source_timeout: Duration,
    capture_lifetime: Duration,
    on_wait: impl Fn(),
    on_expired: impl Fn(String),
) {
    let _exit_guard = WatchdogExitGuard(sync);
    loop {
        let expired = {
            let mut state = sync.lock();
            loop {
                if state.shutdown {
                    return;
                }
                let Some(remaining) = state.next_expiry_delay(source_timeout, capture_lifetime)
                else {
                    on_wait();
                    state = sync.wait(state);
                    continue;
                };
                if remaining.is_zero() {
                    break state.pending.take().map(|p| {
                        p.cancelled.store(true, Ordering::SeqCst);
                        p.id
                    });
                }
                on_wait();
                let (next_state, _) = sync.wait_timeout(state, remaining);
                state = next_state;
            }
        };
        if let Some(id) = expired {
            on_expired(id);
        }
    }
}

pub(super) fn ensure_watchdog(app: tauri::AppHandle) {
    let mut slot = watchdog_slot().lock().unwrap_or_else(|e| e.into_inner());
    let should_spawn = {
        let mut state = registry().lock();
        state.shutdown = false;
        if state.watchdog_running {
            false
        } else {
            state.watchdog_running = true;
            true
        }
    };
    if !should_spawn {
        return;
    }
    let handle = std::thread::spawn(move || {
        run_watchdog_with(
            registry(),
            SOURCE_TIMEOUT,
            CAPTURE_LIFETIME,
            || {},
            move |id| {
                super::emit(
                    &app,
                    "failed",
                    Some(id),
                    Some("Image transfer timed out".into()),
                );
            },
        );
    });
    *slot = Some(handle);
}

pub(super) fn stop_registry() {
    {
        let mut state = registry().lock();
        state.enabled = false;
        state.shutdown = true;
        if let Some(pending) = state.pending.take() {
            pending.cancelled.store(true, Ordering::SeqCst);
        }
        registry().notify_all();
    }
    let handle = watchdog_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(handle) = handle {
        if handle.thread().id() != std::thread::current().id() {
            let _ = handle.join();
        }
    }
}

pub(super) fn mark_installed(any_registered: bool) {
    registry().lock().installed |= any_registered;
}

pub(super) fn is_available() -> bool {
    let state = registry().lock();
    state.enabled && !state.worker_running && state.pending.is_none()
}

pub(super) fn begin_drop(id: String, cancelled: Arc<AtomicBool>) -> bool {
    let mut state = registry().lock();
    if !state.enabled || state.worker_running || state.pending.is_some() {
        return false;
    }
    state.worker_running = true;
    state.pending = Some(Pending {
        id,
        created: Instant::now(),
        cancelled,
        payload: None,
        consuming: false,
        acknowledged: false,
    });
    registry().notify_all();
    true
}

pub(super) struct WorkerExitGuard<'a> {
    sync: &'a RegistrySync,
    id: Option<String>,
}

impl<'a> WorkerExitGuard<'a> {
    pub(super) fn new(sync: &'a RegistrySync, id: String) -> Self {
        Self { sync, id: Some(id) }
    }

    pub(super) fn disarm(&mut self) {
        self.id = None;
    }
}

impl Drop for WorkerExitGuard<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.sync.abort_drop(&id);
        }
    }
}

pub(super) fn worker_exit_guard(id: String) -> WorkerExitGuard<'static> {
    WorkerExitGuard::new(registry(), id)
}

pub(super) fn abort_drop(id: &str) {
    registry().abort_drop(id);
}

pub(super) fn complete_drop(
    id: &str,
    cancelled: &AtomicBool,
    result: Result<Payload, String>,
) -> Option<Result<(), String>> {
    let mut state = registry().lock();
    state.worker_running = false;
    if cancelled.load(Ordering::SeqCst) {
        registry().notify_all();
        return None;
    }
    let Some(pending) = state.pending.as_mut().filter(|p| p.id == id) else {
        registry().notify_all();
        return None;
    };
    match result {
        Ok(payload) => {
            pending.payload = Some(payload);
            pending.created = Instant::now();
            registry().notify_all();
            Some(Ok(()))
        }
        Err(message) => {
            state.pending.take();
            registry().notify_all();
            Some(Err(message))
        }
    }
}

pub fn enable() -> Result<(), String> {
    let mut state = registry().lock();
    if !state.installed {
        return Err("Native drop handler is not ready".into());
    }
    state.enabled = true;
    Ok(())
}

pub fn release(id: &str) {
    let mut state = registry().lock();
    if state.pending.as_ref().is_some_and(|p| p.id == id) {
        if let Some(pending) = state.pending.take() {
            pending.cancelled.store(true, Ordering::SeqCst);
        }
        registry().notify_all();
    }
}

pub(super) fn describe_with(
    id: &str,
    read_svg: impl FnOnce(&Path) -> Result<Option<String>, String>,
) -> Result<DropPayload, String> {
    let capture_path = {
        let mut state = registry().lock();
        let pending = state
            .pending
            .as_mut()
            .filter(|p| p.id == id && !p.consuming && !p.cancelled.load(Ordering::SeqCst))
            .ok_or("Drop is expired or already consumed")?;
        match pending
            .payload
            .as_ref()
            .ok_or("Drop content is not ready")?
        {
            Payload::Path(path) => {
                let payload = DropPayload::Path { path: path.clone() };
                pending.acknowledged = true;
                registry().notify_all();
                return Ok(payload);
            }
            Payload::Url(url) => {
                let payload = DropPayload::Url { url: url.clone() };
                pending.acknowledged = true;
                registry().notify_all();
                return Ok(payload);
            }
            Payload::Capture(capture) if capture.dib => {
                pending.acknowledged = true;
                registry().notify_all();
                return Ok(DropPayload::Capture { svg_text: None });
            }
            Payload::Capture(capture) => capture.path.clone(),
        }
    };

    // Release the registry lock before up to 8 MiB of disk I/O so drag/drop UI
    // callbacks and the watchdog are never blocked.
    let svg_result = read_svg(&capture_path);

    let mut state = registry().lock();
    let pending = state
        .pending
        .as_mut()
        .filter(|p| {
            p.id == id
                && !p.consuming
                && !p.cancelled.load(Ordering::SeqCst)
                && matches!(p.payload, Some(Payload::Capture(ref c)) if !c.dib)
        })
        .ok_or("Drop is expired or already consumed")?;
    let svg_text = svg_result?;
    pending.acknowledged = true;
    registry().notify_all();
    Ok(DropPayload::Capture { svg_text })
}

pub fn describe(id: &str) -> Result<DropPayload, String> {
    describe_with(id, crate::image_import::svg_text)
}

pub fn claim(id: &str) -> Result<CaptureLease, String> {
    let mut state = registry().lock();
    let pending = state
        .pending
        .as_mut()
        .filter(|p| p.id == id && !p.consuming && !p.cancelled.load(Ordering::SeqCst))
        .ok_or("Drop is expired or already consumed")?;
    if !matches!(pending.payload, Some(Payload::Capture(_))) {
        return Err("Drop does not contain an image capture".into());
    }
    let Some(Payload::Capture(capture)) = pending.payload.take() else {
        unreachable!()
    };
    pending.consuming = true;
    pending.acknowledged = true;
    registry().notify_all();
    Ok(CaptureLease {
        capture,
        cancelled: pending.cancelled.clone(),
        id: id.into(),
    })
}
