use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use windows::{
    core::{implement, Error, IUnknown, Interface, Result, BOOL, GUID, PCWSTR},
    Win32::{
        Foundation::{
            CLASS_E_NOAGGREGATION, COLORREF, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HINSTANCE, HWND,
            LPARAM, LRESULT, RECT, WPARAM,
        },
        Graphics::Gdi::{InvalidateRect, LOGFONTW},
        System::{
            Com::{
                CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject, CoTaskMemFree,
                CoUninitialize, IClassFactory, IClassFactory_Impl, CLSCTX_LOCAL_SERVER,
                COINIT_APARTMENTTHREADED, REGCLS_MULTIPLEUSE,
            },
            LibraryLoader::GetModuleHandleW,
            Ole::{IObjectWithSite, IObjectWithSite_Impl, IOleWindow, IOleWindow_Impl},
        },
        UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            Shell::{
                IInitializeWithItem, IInitializeWithItem_Impl, IPreviewHandler,
                IPreviewHandlerFrame, IPreviewHandlerVisuals, IPreviewHandlerVisuals_Impl,
                IPreviewHandler_Impl, PropertiesSystem::IInitializeWithFile,
                PropertiesSystem::IInitializeWithFile_Impl, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
                KillTimer, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassW, SetParent,
                SetTimer, TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE,
                WM_TIMER, WNDCLASSW,
            },
        },
    },
};

use super::{
    archive_pane::{
        create_preview_child, enqueue_preview_list, register_job, unregister_job, PreviewContent,
        PreviewJob, PreviewPane,
    },
    archive_render::paint_now,
    image_pane::ImagePane,
    log::{log_error, log_event},
    media_loader::MediaKind,
    theme::Theme,
    PREVIEW_HANDLER_CLSID,
};

static ACTIVE_HANDLERS: AtomicUsize = AtomicUsize::new(0);
static SERVER_LOCKS: AtomicUsize = AtomicUsize::new(0);
static PUMP_WINDOW: AtomicIsize = AtomicIsize::new(0);
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
// Start at 1 so the first DoPreview never collides with PreviewState::default().epoch (0).
static PREVIEW_EPOCH: AtomicU64 = AtomicU64::new(1);

// Idle shutdown keeps one warm server while the user browses files, so only
// the first preview pays process startup. Timer changes run on the pump thread.
const IDLE_TIMER_ID: usize = 1;
const IDLE_QUIT_MS: u32 = 30_000;
const WM_APP_ARM_IDLE: u32 = 0x8000;
const WM_APP_DISARM_IDLE: u32 = 0x8001;
// Deferred host work. COM entry points only record intent and return so the
// host thread never blocks on cross-process window calls.
const WM_APP_TASK: u32 = 0x8003;
const TASK_CREATE: usize = 1;
const TASK_POSITION: usize = 2;
const TASK_TEARDOWN: usize = 3;
const TASK_BACKGROUND: usize = 4;
const TASK_FOCUS: usize = 5;
const TASK_FONT: usize = 6;
const TASK_UNLOAD: usize = 7;

// The private window receives timers even inside WebView2's nested pump.
static IDLE_TIMER_ACTUAL: AtomicUsize = AtomicUsize::new(0);

fn lock_state(state: &Arc<Mutex<PreviewState>>) -> std::sync::MutexGuard<'_, PreviewState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn run() -> Result<()> {
    log_event("server start");
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let result = run_initialized();
    unsafe { CoUninitialize() };
    result
}

fn run_initialized() -> Result<()> {
    let pump = unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(pump_proc),
            hInstance: instance,
            lpszClassName: windows::core::w!("QuiviTPreviewPump"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            windows::core::w!(""),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )?
    };
    PUMP_WINDOW.store(pump.0 as isize, Ordering::Release);
    let result = run_pump();
    PUMP_WINDOW.store(0, Ordering::Release);
    unsafe {
        let _ = DestroyWindow(pump);
    }
    result
}

fn run_pump() -> Result<()> {
    let factory: IClassFactory = PreviewClassFactory.into();
    let cookie = unsafe {
        CoRegisterClassObject(
            &PREVIEW_HANDLER_CLSID,
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )?
    };
    log_event("server registered");
    let image_cookie = match unsafe {
        CoRegisterClassObject(
            &GUID::from_u128(super::super::contract::IMAGE_PREVIEW_CLSID),
            &factory,
            CLSCTX_LOCAL_SERVER,
            REGCLS_MULTIPLEUSE,
        )
    } {
        Ok(cookie) => cookie,
        Err(error) => {
            unsafe {
                let _ = CoRevokeClassObject(cookie);
            }
            return Err(error);
        }
    };
    arm_idle_timeout();
    unsafe {
        let mut message = MSG::default();
        let result = loop {
            if QUIT_REQUESTED.load(Ordering::Acquire) {
                break Ok(());
            }
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => break Err(Error::from_thread()),
                0 => break Ok(()),
                _ => {}
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        };
        log_event("server message loop exit");
        CoRevokeClassObject(cookie)?;
        CoRevokeClassObject(image_cookie)?;
        result
    }
}

unsafe extern "system" fn pump_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_APP_ARM_IDLE => {
            let previous = IDLE_TIMER_ACTUAL.swap(0, Ordering::Relaxed);
            if previous != 0 {
                let _ = KillTimer(Some(hwnd), previous);
            }
            let timer = SetTimer(Some(hwnd), IDLE_TIMER_ID, IDLE_QUIT_MS, None);
            IDLE_TIMER_ACTUAL.store(timer, Ordering::Relaxed);
            if timer == 0 {
                log_error("server idle timer failed");
            }
        }
        WM_APP_DISARM_IDLE => {
            let previous = IDLE_TIMER_ACTUAL.swap(0, Ordering::Relaxed);
            if previous != 0 {
                let _ = KillTimer(Some(hwnd), previous);
            }
        }
        WM_TIMER => {
            if wparam.0 == IDLE_TIMER_ACTUAL.load(Ordering::Relaxed)
                && ACTIVE_HANDLERS.load(Ordering::Relaxed) == 0
                && SERVER_LOCKS.load(Ordering::Relaxed) == 0
            {
                log_event("server idle timeout");
                QUIT_REQUESTED.store(true, Ordering::Release);
                PostQuitMessage(0);
            }
        }
        WM_APP_TASK => {
            let task = Box::from_raw(lparam.0 as *mut PumpTask);
            match wparam.0 {
                TASK_CREATE => pump_create(&task.state),
                TASK_POSITION => pump_position(&task.state),
                TASK_TEARDOWN => pump_teardown(&task.state),
                TASK_UNLOAD => pump_unload(&task.state, task.epoch),
                TASK_BACKGROUND => pump_background(&task.state),
                TASK_FOCUS => pump_focus(&task.state),
                TASK_FONT => pump_font(&task.state),
                _ => {}
            }
        }
        _ => return DefWindowProcW(hwnd, message, wparam, lparam),
    }
    LRESULT(0)
}

#[implement(IClassFactory)]
struct PreviewClassFactory;

impl IClassFactory_Impl for PreviewClassFactory_Impl {
    fn CreateInstance(
        &self,
        outer: windows::core::Ref<IUnknown>,
        riid: *const GUID,
        result: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if !outer.is_null() {
            log_event("CreateInstance rejected aggregation");
            return Err(Error::from(CLASS_E_NOAGGREGATION));
        }
        if riid.is_null() || result.is_null() {
            return Err(Error::from(E_POINTER));
        }
        unsafe {
            *result = std::ptr::null_mut();
        }
        ACTIVE_HANDLERS.fetch_add(1, Ordering::Relaxed);
        disarm_idle_timeout();
        let preview: IUnknown = PreviewHandler {
            state: Arc::new(Mutex::new(PreviewState::default())),
        }
        .into();
        let queried = unsafe { preview.query(riid, result) };
        if queried.is_err() {
            log_error("CreateInstance QueryInterface failed");
        } else {
            log_event("CreateInstance ok");
        }
        queried.ok()
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
            disarm_idle_timeout();
        } else if SERVER_LOCKS
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                count.checked_sub(1)
            })
            .is_ok_and(|old| old == 1)
            && ACTIVE_HANDLERS.load(Ordering::Relaxed) == 0
        {
            arm_idle_timeout();
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ActivePane {
    #[default]
    None,
    Archive,
    Image,
}

#[derive(Default)]
struct PreviewState {
    file_path: Option<PathBuf>,
    display_name: Option<String>,
    parent: HWND,
    rect: RECT,
    site: Option<IPreviewHandlerFrame>,
    active: ActivePane,
    pane: Option<Box<PreviewPane>>,
    image_pane: Option<ImagePane>,
    background: Option<COLORREF>,
    custom_font: Option<LOGFONTW>,
    custom_text_color: Option<COLORREF>,
    pending_preview: Option<PreviewParams>,
    epoch: u64,
    applied_parent: HWND,
    applied_rect: RECT,
    image_applied_parent: HWND,
    image_applied_rect: RECT,
}

enum Materialized {
    List(PathBuf),
    Image(PathBuf, MediaKind),
    NotArchive,
}

struct PreviewParams {
    materialized: Materialized,
    theme: Theme,
    epoch: u64,
    custom_font: Option<LOGFONTW>,
    display_name: String,
}

struct PumpTask {
    state: Arc<Mutex<PreviewState>>,
    epoch: Option<u64>,
}

fn post_task(state: &Arc<Mutex<PreviewState>>, kind: usize) {
    post_task_for_epoch(state, kind, None);
}

fn post_task_for_epoch(state: &Arc<Mutex<PreviewState>>, kind: usize, epoch: Option<u64>) {
    let Some(hwnd) = pump_window() else {
        return;
    };
    let ptr = Box::into_raw(Box::new(PumpTask {
        state: state.clone(),
        epoch,
    }));
    let posted =
        unsafe { PostMessageW(Some(hwnd), WM_APP_TASK, WPARAM(kind), LPARAM(ptr as isize)) };
    if posted.is_err() {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

#[implement(
    IPreviewHandler,
    IPreviewHandlerVisuals,
    IObjectWithSite,
    IOleWindow,
    IInitializeWithFile,
    IInitializeWithItem
)]
struct PreviewHandler {
    state: Arc<Mutex<PreviewState>>,
}

impl Drop for PreviewHandler {
    fn drop(&mut self) {
        // Window and controller ownership must end on the pump thread.
        post_task(&self.state, TASK_TEARDOWN);
        let remaining = ACTIVE_HANDLERS.fetch_sub(1, Ordering::Relaxed);
        log_event(&format!(
            "handler drop remaining={}",
            remaining.saturating_sub(1)
        ));
        if remaining == 1 {
            arm_idle_timeout();
        }
    }
}

fn pump_window() -> Option<HWND> {
    let value = PUMP_WINDOW.load(Ordering::Acquire);
    (value != 0).then_some(HWND(value as _))
}

fn arm_idle_timeout() {
    if let Some(hwnd) = pump_window() {
        let posted = unsafe { PostMessageW(Some(hwnd), WM_APP_ARM_IDLE, WPARAM(0), LPARAM(0)) };
        log_event(&format!("arm post ok={}", posted.is_ok()));
    }
}

fn disarm_idle_timeout() {
    if let Some(hwnd) = pump_window() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_DISARM_IDLE, WPARAM(0), LPARAM(0));
        }
    }
}

impl IInitializeWithFile_Impl for PreviewHandler_Impl {
    fn Initialize(&self, file_path: &PCWSTR, _mode: u32) -> Result<()> {
        let path = unsafe { file_path.to_string() }
            .map(PathBuf::from)
            .map_err(|error| {
                Error::new(
                    E_NOINTERFACE,
                    format!("Preview path is not readable: {error}"),
                )
            })?;
        log_event(&format!("Initialize file path={}", path.display()));
        let mut state = lock_state(&self.state);
        state.display_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        state.file_path = Some(path);
        Ok(())
    }
}

impl IInitializeWithItem_Impl for PreviewHandler_Impl {
    fn Initialize(
        &self,
        item: windows::core::Ref<windows::Win32::UI::Shell::IShellItem>,
        _mode: u32,
    ) -> Result<()> {
        let shell_item = (*item).as_ref().ok_or_else(|| Error::from(E_NOINTERFACE))?;
        let display = unsafe { shell_item.GetDisplayName(SIGDN_FILESYSPATH)? };
        let path = unsafe { display.to_string() };
        unsafe { CoTaskMemFree(Some(display.0.cast())) };
        let path = path
            .map_err(|error| {
                Error::new(
                    E_NOINTERFACE,
                    format!("Preview path is not readable: {error}"),
                )
            })
            .map(PathBuf::from)?;
        log_event(&format!("Initialize item path={}", path.display()));
        let mut state = lock_state(&self.state);
        state.display_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        state.file_path = Some(path);
        Ok(())
    }
}

impl IObjectWithSite_Impl for PreviewHandler_Impl {
    fn SetSite(&self, site: windows::core::Ref<IUnknown>) -> Result<()> {
        lock_state(&self.state).site = (*site).as_ref().and_then(|value| value.cast().ok());
        Ok(())
    }

    fn GetSite(&self, _riid: *const GUID, _site: *mut *mut core::ffi::c_void) -> Result<()> {
        Err(Error::from(E_NOINTERFACE))
    }
}

impl IOleWindow_Impl for PreviewHandler_Impl {
    fn GetWindow(&self) -> Result<HWND> {
        Ok(lock_state(&self.state).parent)
    }

    fn ContextSensitiveHelp(&self, _enter_mode: BOOL) -> Result<()> {
        Err(Error::from(E_NOTIMPL))
    }
}

impl IPreviewHandlerVisuals_Impl for PreviewHandler_Impl {
    fn SetBackgroundColor(&self, color: COLORREF) -> Result<()> {
        let mut state = lock_state(&self.state);
        state.background = Some(color);
        drop(state);
        post_task(&self.state, TASK_BACKGROUND);
        Ok(())
    }

    fn SetFont(&self, font: *const LOGFONTW) -> Result<()> {
        let lf = unsafe { font.as_ref() }.copied();
        let mut state = lock_state(&self.state);
        state.custom_font = lf;
        drop(state);
        post_task(&self.state, TASK_FONT);
        Ok(())
    }

    fn SetTextColor(&self, color: COLORREF) -> Result<()> {
        let mut state = lock_state(&self.state);
        state.custom_text_color = Some(color);
        drop(state);
        post_task(&self.state, TASK_BACKGROUND);
        Ok(())
    }
}

impl IPreviewHandler_Impl for PreviewHandler_Impl {
    fn SetWindow(&self, parent: HWND, rect: *const RECT) -> Result<()> {
        let has_active = {
            let mut state = lock_state(&self.state);
            state.parent = parent;
            if let Some(rect) = unsafe { rect.as_ref() } {
                state.rect = *rect;
            }
            let active = state.active != ActivePane::None;
            log_event(&format!(
                "SetWindow parent={:?} rect=({},{},{},{}) active={active}",
                state.parent.0, state.rect.left, state.rect.top, state.rect.right, state.rect.bottom,
            ));
            active
        };
        if has_active {
            post_task(&self.state, TASK_POSITION);
        }
        Ok(())
    }

    fn SetRect(&self, rect: *const RECT) -> Result<()> {
        let has_active = {
            let mut state = lock_state(&self.state);
            if let Some(rect) = unsafe { rect.as_ref() } {
                state.rect = *rect;
            }
            let active = state.active != ActivePane::None;
            log_event(&format!(
                "SetRect rect=({},{},{},{}) active={active}",
                state.rect.left, state.rect.top, state.rect.right, state.rect.bottom,
            ));
            active
        };
        if has_active {
            post_task(&self.state, TASK_POSITION);
        }
        Ok(())
    }

    fn DoPreview(&self) -> Result<()> {
        let (file_path, theme, custom_font, state_display_name) = {
            let state = lock_state(&self.state);
            if state.file_path.is_none() {
                log_event("DoPreview no source");
                return Err(Error::new(
                    E_NOINTERFACE,
                    "Explorer did not provide a preview file path.",
                ));
            }
            (
                state.file_path.clone(),
                Theme::for_preview(state.background, state.custom_text_color),
                state.custom_font,
                state.display_name.clone(),
            )
        };
        let display_name = state_display_name.unwrap_or_else(|| {
            file_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Archive".into())
        });
        let materialized = file_path
            .as_deref()
            .map(preview_source)
            .unwrap_or(Materialized::NotArchive);
        {
            let mut state = lock_state(&self.state);
            let epoch = PREVIEW_EPOCH.fetch_add(1, Ordering::Relaxed);
            state.epoch = epoch;
            if let Some(pane) = state.image_pane.as_ref() {
                pane.cancel();
            }
            state.pending_preview = Some(PreviewParams {
                materialized,
                theme,
                epoch,
                custom_font,
                display_name,
            });
            log_event("DoPreview posted");
        }
        post_task(&self.state, TASK_CREATE);
        Ok(())
    }

    fn Unload(&self) -> Result<()> {
        log_event("Unload");
        let epoch = {
            let mut state = lock_state(&self.state);
            state.epoch = PREVIEW_EPOCH.fetch_add(1, Ordering::Relaxed);
            state.pending_preview = None;
            state.file_path = None;
            state.display_name = None;
            state.site = None;
            if let Some(pane) = state.image_pane.as_ref() {
                pane.cancel();
            }
            state.epoch
        };
        post_task_for_epoch(&self.state, TASK_UNLOAD, Some(epoch));
        Ok(())
    }

    fn SetFocus(&self) -> Result<()> {
        post_task(&self.state, TASK_FOCUS);
        Ok(())
    }

    fn QueryFocus(&self) -> Result<HWND> {
        unsafe { Ok(GetFocus()) }
    }

    fn TranslateAccelerator(&self, message: *const MSG) -> Result<()> {
        let site = lock_state(&self.state).site.clone();
        if let Some(site) = site.as_ref() {
            unsafe { return site.TranslateAccelerator(message) };
        }
        Ok(())
    }
}

fn pump_focus(state: &Arc<Mutex<PreviewState>>) {
    let archive_hwnd = {
        let state = lock_state(state);
        match state.active {
            ActivePane::Image => {
                if let Some(pane) = state.image_pane.as_ref().filter(|p| p.is_alive()) {
                    pane.focus();
                }
                return;
            }
            ActivePane::Archive => state.pane.as_ref().map(|pane| pane.hwnd),
            ActivePane::None => None,
        }
    };
    if let Some(hwnd) = archive_hwnd.filter(|h| !h.0.is_null()) {
        unsafe {
            let _ = SetFocus(Some(hwnd));
        }
    }
}

fn pump_background(state: &Arc<Mutex<PreviewState>>) {
    let mut state = lock_state(state);
    let theme = Theme::for_preview(state.background, state.custom_text_color);
    if let Some(pane) = state.pane.as_mut() {
        pane.theme = theme;
        if !pane.hwnd.0.is_null() {
            let _ = unsafe { InvalidateRect(Some(pane.hwnd), None, false) };
        }
    }
    if let Some(pane) = state.image_pane.as_mut().filter(|p| p.is_alive()) {
        pane.set_background(theme.surface);
    }
}

fn pump_font(state: &Arc<Mutex<PreviewState>>) {
    let mut state = lock_state(state);
    let custom_font = state.custom_font;
    if let Some(pane) = state.pane.as_mut() {
        pane.update_font(custom_font);
        if !pane.hwnd.0.is_null() {
            let _ = unsafe { InvalidateRect(Some(pane.hwnd), None, false) };
        }
    }
}

fn destroy_archive_pane(state: &Arc<Mutex<PreviewState>>) {
    let archive = {
        let mut guard = lock_state(state);
        if guard.active == ActivePane::Archive {
            guard.active = ActivePane::None;
        }
        guard.pane.take()
    };
    if let Some(pane) = archive {
        unregister_job(pane.hwnd);
        if !pane.hwnd.0.is_null() {
            let _ = unsafe { DestroyWindow(pane.hwnd) };
        }
        drop(pane);
    }
}

fn unload_warm_image_pane(state: &Arc<Mutex<PreviewState>>) {
    let dead = {
        let mut guard = lock_state(state);
        if guard.active == ActivePane::Image {
            guard.active = ActivePane::None;
        }
        match guard.image_pane.as_ref() {
            Some(pane) if pane.is_alive() => {
                pane.unload();
                None
            }
            Some(_) => guard.image_pane.take(),
            None => None,
        }
    };
    drop(dead);
}

fn destroy_all_panes(state: &Arc<Mutex<PreviewState>>) {
    let (image, archive) = {
        let mut guard = lock_state(state);
        guard.active = ActivePane::None;
        (guard.image_pane.take(), guard.pane.take())
    };
    drop(image);
    if let Some(pane) = archive {
        unregister_job(pane.hwnd);
        if !pane.hwnd.0.is_null() {
            let _ = unsafe { DestroyWindow(pane.hwnd) };
        }
        drop(pane);
    }
}

fn resize_child(hwnd: HWND, rect: RECT) -> Result<()> {
    unsafe {
        MoveWindow(
            hwnd,
            rect.left,
            rect.top,
            (rect.right - rect.left).max(0),
            (rect.bottom - rect.top).max(0),
            true,
        )?;
    }
    Ok(())
}

fn rect_equal(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

/// Builds or reloads the active preview on the pump thread, outside any host
/// call. Reuses one warm WebView2 `ImagePane` per `PreviewHandler`.
fn pump_create(state: &Arc<Mutex<PreviewState>>) {
    let params = {
        let mut guard = lock_state(state);
        guard.pending_preview.take()
    };
    let Some(params) = params else {
        return;
    };
    destroy_archive_pane(state);
    if lock_state(state).epoch != params.epoch {
        return;
    }

    if let Materialized::Image(path, kind) = params.materialized {
        let (reused, dead_image, parent, area) = {
            let mut guard = lock_state(state);
            let parent = guard.parent;
            let area = guard.rect;
            if guard.image_pane.as_ref().is_some_and(ImagePane::is_alive) {
                guard.active = ActivePane::Image;
                (true, None, parent, area)
            } else {
                (false, guard.image_pane.take(), parent, area)
            }
        };
        drop(dead_image);

        if reused {
            // Sync parent/rect while the warm HWND may still be hidden so
            // reload's SW_SHOWNOACTIVATE never flashes at a stale location.
            pump_position(state);
            {
                let mut guard = lock_state(state);
                if guard.epoch != params.epoch {
                    return;
                }
                if let Some(pane) = guard.image_pane.as_mut() {
                    pane.reload(path, kind, params.theme.surface);
                }
            }
            pump_background(state);
            pump_position(state);
            return;
        }

        match ImagePane::create(parent, area, path, kind, params.theme.surface) {
            Ok(pane) => {
                let mut guard = lock_state(state);
                if guard.epoch != params.epoch {
                    drop(guard);
                    drop(pane);
                    return;
                }
                guard.image_pane = Some(pane);
                guard.active = ActivePane::Image;
                guard.image_applied_parent = parent;
                guard.image_applied_rect = area;
            }
            Err(error) => log_error(&format!("image preview child failed: {error}")),
        }
        pump_background(state);
        pump_position(state);
        return;
    }

    unload_warm_image_pane(state);
    if lock_state(state).epoch != params.epoch {
        return;
    }

    let mut pane = Box::new(PreviewPane::loading(
        params.theme,
        params.epoch,
        params.custom_font,
        params.display_name.clone(),
    ));
    let worker_input = match params.materialized {
        Materialized::Image(_, _) => unreachable!(),
        Materialized::List(path) => Some(path),
        Materialized::NotArchive => {
            pane.content = PreviewContent::Message(
                "This preview is available only for QuiviT archive types. Open this file in QuiviT."
                    .into(),
            );
            None
        }
    };
    let (parent, area) = {
        let guard = lock_state(state);
        (guard.parent, guard.rect)
    };
    let hwnd = match create_preview_child(parent, area, pane.as_mut()) {
        Ok(hwnd) => hwnd,
        Err(error) => {
            log_error(&format!("preview create child failed: {error}"));
            return;
        }
    };
    pane.hwnd = hwnd;
    if lock_state(state).epoch != params.epoch {
        let _ = unsafe { DestroyWindow(hwnd) };
        return;
    }
    paint_now(hwnd, &mut pane);
    let job = Arc::new(PreviewJob::new(params.epoch));
    register_job(hwnd, job.clone());
    {
        let mut guard = lock_state(state);
        guard.applied_parent = parent;
        guard.applied_rect = area;
        guard.active = ActivePane::Archive;
        guard.pane = Some(pane);
    }
    pump_background(state);
    pump_position(state);
    if let Some(path) = worker_input {
        log_event(&format!("preview worker enqueue path={}", path.display()));
        enqueue_preview_list(
            path,
            params.epoch,
            params.display_name,
            job,
            hwnd.0 as isize,
        );
    } else {
        log_event("preview worker skipped (message pane)");
    }
}

/// Repositions the active child on the pump thread. Skips no-op moves.
fn pump_position(state: &Arc<Mutex<PreviewState>>) {
    let (active, hwnd, parent, area, parent_changed, move_needed) = {
        let mut guard = lock_state(state);
        match guard.active {
            ActivePane::Archive => {
                let Some(hwnd) = guard.pane.as_ref().map(|pane| pane.hwnd) else {
                    return;
                };
                let parent_changed = guard.parent != guard.applied_parent;
                let changed = parent_changed || !rect_equal(guard.rect, guard.applied_rect);
                if changed {
                    guard.applied_parent = guard.parent;
                    guard.applied_rect = guard.rect;
                }
                (
                    ActivePane::Archive,
                    hwnd,
                    guard.parent,
                    guard.rect,
                    parent_changed,
                    changed,
                )
            }
            ActivePane::Image => {
                let Some(hwnd) = guard
                    .image_pane
                    .as_ref()
                    .filter(|p| p.is_alive())
                    .map(ImagePane::hwnd)
                else {
                    return;
                };
                let parent_changed = guard.parent != guard.image_applied_parent;
                let changed = parent_changed || !rect_equal(guard.rect, guard.image_applied_rect);
                if changed {
                    guard.image_applied_parent = guard.parent;
                    guard.image_applied_rect = guard.rect;
                }
                (
                    ActivePane::Image,
                    hwnd,
                    guard.parent,
                    guard.rect,
                    parent_changed,
                    changed,
                )
            }
            ActivePane::None => return,
        }
    };
    if !move_needed || hwnd.0.is_null() {
        return;
    }
    if parent_changed {
        // SetParent hides and re-shows even a child whose parent is unchanged.
        unsafe { SetParent(hwnd, Some(parent)).ok() };
    }
    if resize_child(hwnd, area).is_ok() && active == ActivePane::Archive {
        repaint_archive_now(state, hwnd);
    }
}

fn repaint_archive_now(state: &Arc<Mutex<PreviewState>>, hwnd: HWND) {
    let mut guard = lock_state(state);
    if let Some(pane) = guard.pane.as_mut() {
        if pane.hwnd == hwnd {
            paint_now(hwnd, pane);
        }
    }
}

/// Unloads the current preview while keeping the warm WebView2 controller alive
/// for the lifetime of this `PreviewHandler`.
fn pump_unload(state: &Arc<Mutex<PreviewState>>, epoch: Option<u64>) {
    {
        let mut guard = lock_state(state);
        if epoch.is_some_and(|epoch| epoch != guard.epoch) {
            return;
        }
        guard.pending_preview = None;
    }
    destroy_archive_pane(state);
    unload_warm_image_pane(state);
}

/// Final teardown when the `PreviewHandler` COM object drops.
fn pump_teardown(state: &Arc<Mutex<PreviewState>>) {
    {
        let mut guard = lock_state(state);
        guard.pending_preview = None;
    }
    destroy_all_panes(state);
}

fn preview_source(path: &Path) -> Materialized {
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(crate::formats::is_archive_ext)
    {
        return Materialized::List(path.to_path_buf());
    }
    MediaKind::for_path(path)
        .map(|kind| Materialized::Image(path.to_path_buf(), kind))
        .unwrap_or(Materialized::NotArchive)
}

#[cfg(test)]
#[path = "../../../tests/previews_archive_tests.rs"]
mod tests;
