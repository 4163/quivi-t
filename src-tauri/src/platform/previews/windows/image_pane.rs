use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    num::NonZeroIsize,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicIsize, AtomicU32, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
};

use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;
use windows::{
    core::{w, Error},
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, DrawTextW, EndPaint, FillRect, GetStockObject, InvalidateRect, SetBkMode,
            SetDCBrushColor, SetTextColor, DC_BRUSH, DT_CENTER, DT_NOPREFIX, DT_WORDBREAK, HBRUSH,
            HDC, PAINTSTRUCT, TRANSPARENT,
        },
        System::{Com::CoTaskMemFree, LibraryLoader::GetModuleHandleW},
        UI::{
            Input::KeyboardAndMouse::SetFocus,
            Shell::{FOLDERID_LocalAppDataLow, SHGetKnownFolderPath, KF_FLAG_CREATE},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW,
                KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SetTimer, SetWindowLongPtrW,
                ShowWindow, CREATESTRUCTW, GWLP_USERDATA, IDC_ARROW, SW_HIDE, SW_SHOWNOACTIVATE,
                WINDOW_EX_STYLE, WM_APP, WM_ERASEBKGND, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
                WM_SIZE, WM_TIMER, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
                WS_VISIBLE,
            },
        },
    },
};
use wry::{
    raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    },
    WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

use super::{
    bitmap::{paint_buffered, Bitmap},
    log::{log_error, log_event},
    media_loader::{queue_media, LoadJob, LoadRequest, MediaKind, Payload},
    theme::{css_color, foreground, foreground_colorref, rgba},
};

const WM_MEDIA_READY: u32 = WM_APP + 20;
const WM_BACKGROUND: u32 = WM_APP + 21;
const WM_FOCUS: u32 = WM_APP + 22;
const WM_RELOAD: u32 = WM_APP + 23;
const WM_UNLOAD: u32 = WM_APP + 24;
const READY_TIMER: usize = 1;
const ORIGIN: &str = "https://quivit-preview.localhost/";
const ORIGIN_QUERY_PREFIX: &str = "https://quivit-preview.localhost/?";
const SCHEME_ORIGIN: &str = "quivit-preview://localhost/";
const SCHEME_QUERY_PREFIX: &str = "quivit-preview://localhost/?";
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-src 'none'; object-src 'none'";
const SVG_CSP: &str = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'";
const RESET_SCRIPT: &str = "if(window.__quivitPreviewReset){window.__quivitPreviewReset()}";

static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
static WEBVIEW_DATA_DIR: OnceLock<Result<PathBuf, String>> = OnceLock::new();
static NEXT_WINDOW_ID: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static WEB_ENVIRONMENT: RefCell<Option<ICoreWebView2Environment>> = const { RefCell::new(None) };
    static BROWSER_BUILDING: Cell<bool> = const { Cell::new(false) };
}

struct BrowserBuild;
impl Drop for BrowserBuild {
    fn drop(&mut self) {
        BROWSER_BUILDING.with(|busy| busy.set(false));
    }
}

#[derive(Clone)]
struct ActiveMedia {
    bytes: Arc<[u8]>,
    mime: &'static str,
}

struct WindowState {
    id: usize,
    background: Arc<AtomicU32>,
    hwnd: AtomicIsize,
    load_epoch: AtomicUsize,
    current_job: Mutex<Arc<LoadJob>>,
    active_media: Arc<Mutex<Option<ActiveMedia>>>,
    message: RefCell<Vec<u16>>,
    bitmap: RefCell<Option<Bitmap>>,
    webview: RefCell<Option<Rc<WebView>>>,
    webview_visible: Cell<bool>,
}

impl WindowState {
    fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::Acquire) as _)
    }

    fn current_job(&self) -> Arc<LoadJob> {
        self.current_job
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn clear_active_media(&self) {
        *self
            .active_media
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
}

pub(super) struct ImagePane {
    state: Rc<WindowState>,
}

impl Drop for WindowState {
    fn drop(&mut self) {
        self.webview.get_mut().take();
        self.clear_active_media();
        let hwnd = self.hwnd();
        if !hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(hwnd), READY_TIMER);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

struct Parent(HWND);
impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = NonZeroIsize::new(self.0 .0 as isize).ok_or(HandleError::Unavailable)?;
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(handle)))
        })
    }
}

impl ImagePane {
    pub fn create(
        parent: HWND,
        area: RECT,
        path: PathBuf,
        kind: MediaKind,
        background: COLORREF,
    ) -> Result<Self, String> {
        register_window()?;
        let job = Arc::new(LoadJob::new());
        let state = Rc::new(WindowState {
            id: NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed),
            background: Arc::new(AtomicU32::new(background.0)),
            hwnd: AtomicIsize::new(0),
            load_epoch: AtomicUsize::new(1),
            current_job: Mutex::new(job.clone()),
            active_media: Arc::new(Mutex::new(None)),
            message: RefCell::new(Vec::new()),
            bitmap: RefCell::new(None),
            webview: RefCell::new(None),
            webview_visible: Cell::new(false),
        });
        let instance = unsafe { GetModuleHandleW(None) }.map_err(|error| error.to_string())?;
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("QuiviTImagePreview"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                area.left,
                area.top,
                (area.right - area.left).max(0),
                (area.bottom - area.top).max(0),
                Some(parent),
                None,
                Some(HINSTANCE(instance.0)),
                Some(Rc::as_ptr(&state).cast()),
            )
        }
        .map_err(|error| error.to_string())?;
        state.hwnd.store(hwnd.0 as isize, Ordering::Release);
        queue_media(LoadRequest {
            path,
            kind,
            job,
            hwnd: hwnd.0 as isize,
            window_id: state.id,
            load_epoch: 1,
            ready_message: WM_MEDIA_READY,
        });
        Ok(Self { state })
    }

    pub fn hwnd(&self) -> HWND {
        self.state.hwnd()
    }

    pub fn is_alive(&self) -> bool {
        !self.hwnd().0.is_null()
    }

    fn post(&self, message: u32, value: WPARAM) {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = PostMessageW(Some(hwnd), message, value, LPARAM(self.state.id as isize));
        }
    }

    /// Fast COM-thread cancellation. Does not hide the HWND so a following
    /// warm reload on the same HWND cannot be hidden by a stale message.
    pub fn cancel(&self) {
        self.state.current_job().cancel();
    }

    pub fn reload(&mut self, path: PathBuf, kind: MediaKind, background: COLORREF) {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() {
            return;
        }
        self.cancel();
        let epoch = self.state.load_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let job = Arc::new(LoadJob::new());
        {
            let mut slot = self
                .state
                .current_job
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *slot = job.clone();
        }
        self.state.clear_active_media();
        self.state.background.store(background.0, Ordering::Release);
        // Post WM_RELOAD before queueing the worker so it precedes WM_MEDIA_READY
        // and never pumps Win32/WebView calls while com_server holds PreviewState.
        self.post(WM_RELOAD, WPARAM(epoch));
        queue_media(LoadRequest {
            path,
            kind,
            job,
            hwnd: hwnd.0 as isize,
            window_id: self.state.id,
            load_epoch: epoch,
            ready_message: WM_MEDIA_READY,
        });
    }

    pub fn unload(&self) {
        self.cancel();
        let epoch = self.state.load_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.state.clear_active_media();
        self.post(WM_UNLOAD, WPARAM(epoch));
    }

    pub fn set_background(&mut self, color: COLORREF) {
        self.post(WM_BACKGROUND, WPARAM(color.0 as usize));
    }

    pub fn focus(&self) {
        self.post(WM_FOCUS, WPARAM(0));
    }
}

impl Drop for ImagePane {
    fn drop(&mut self) {
        self.cancel();
        self.state.load_epoch.fetch_add(1, Ordering::AcqRel);
        self.state.clear_active_media();
        let view = self.state.webview.borrow_mut().take();
        drop(view);
        self.state.webview_visible.set(false);
        let hwnd = self.hwnd();
        if !hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(hwnd), READY_TIMER);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

fn register_window() -> Result<(), String> {
    REGISTERED
        .get_or_init(|| unsafe {
            let instance = GetModuleHandleW(None).map_err(|error| error.to_string())?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: HINSTANCE(instance.0),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("QuiviTImagePreview"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                Err(Error::from_thread().to_string())
            } else {
                Ok(())
            }
        })
        .clone()
}

fn webview_data_dir() -> Result<PathBuf, String> {
    WEBVIEW_DATA_DIR
        .get_or_init(|| {
            // Explorer can activate the local server with its low-integrity token.
            let root = unsafe {
                SHGetKnownFolderPath(&FOLDERID_LocalAppDataLow, KF_FLAG_CREATE, None)
            }
            .map_err(|error| error.to_string())?;
            let folder = unsafe { root.to_string() }.map(PathBuf::from);
            unsafe { CoTaskMemFree(Some(root.0.cast())) };
            Ok(folder
                .map_err(|error| error.to_string())?
                .join("QuiviT")
                .join("preview-webview"))
        })
        .clone()
}

fn webview_bounds(area: RECT, min_edge: i32) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(0, 0).into(),
        size: wry::dpi::PhysicalSize::new(
            (area.right - area.left).max(min_edge) as u32,
            (area.bottom - area.top).max(min_edge) as u32,
        )
        .into(),
    }
}

fn is_allowed_navigation_url(url: &str) -> bool {
    url == ORIGIN
        || url.starts_with(ORIGIN_QUERY_PREFIX)
        || url == SCHEME_ORIGIN
        || url.starts_with(SCHEME_QUERY_PREFIX)
}

fn csp_for_request(path: &str, media_mime: Option<&str>) -> &'static str {
    if path == "/media" && media_mime == Some("image/svg+xml") {
        SVG_CSP
    } else {
        CSP
    }
}

fn media_query(epoch: usize, animated: bool, mime: &str) -> String {
    let kind = if mime == "image/svg+xml" { "svg" } else { "raster" };
    let animated_flag = if animated { 1 } else { 0 };
    format!("?v={epoch}&animated={animated_flag}&kind={kind}")
}

fn reload_script(epoch: usize, animated: bool, mime: &str) -> String {
    let kind = if mime == "image/svg+xml" { "svg" } else { "raster" };
    let query = media_query(epoch, animated, mime);
    format!(
        "if(window.__quivitPreviewLoad){{window.__quivitPreviewLoad({epoch},{animated},'{kind}')}}else{{location.replace('/{query}')}}"
    )
}

fn background_script(color: COLORREF) -> String {
    format!(
        "document.documentElement.style.setProperty('--preview-background','{}');document.documentElement.style.setProperty('--preview-foreground','{}')",
        css_color(color),
        foreground(color)
    )
}

fn hide_webview(state: &WindowState) {
    state.clear_active_media();
    let view = state.webview.borrow().clone();
    if let Some(view) = view {
        let _ = view.evaluate_script(RESET_SCRIPT);
        let _ = view.set_visible(false);
    }
    state.webview_visible.set(false);
}

unsafe fn apply_background(hwnd: HWND, state: &WindowState, color: COLORREF) {
    state.background.store(color.0, Ordering::Release);
    let view = state.webview.borrow().clone();
    if let Some(view) = view {
        let _ = view.set_background_color(rgba(color));
        let _ = view.evaluate_script(&background_script(color));
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

fn create_webview(
    hwnd: HWND,
    active_media: Arc<Mutex<Option<ActiveMedia>>>,
    background: Arc<AtomicU32>,
    epoch: usize,
    animated: bool,
    mime: &'static str,
) -> Result<WebView, String> {
    let folder = webview_data_dir()?;
    let mut context = WebContext::new(Some(folder));
    let color = COLORREF(background.load(Ordering::Acquire));
    let parent = Parent(hwnd);
    let mut area = RECT::default();
    unsafe { GetClientRect(hwnd, &mut area) }.map_err(|error| error.to_string())?;
    let mut builder = WebViewBuilder::new_with_web_context(&mut context);
    if let Some(environment) = WEB_ENVIRONMENT.with(|slot| slot.borrow().clone()) {
        builder = builder.with_environment(environment);
    }
    let initial_url = format!("{SCHEME_ORIGIN}{}", media_query(epoch, animated, mime));
    let view = builder
        .with_focused(false)
        .with_additional_browser_args("--block-new-web-contents")
        .with_bounds(webview_bounds(area, 1))
        .with_https_scheme(true)
        .with_background_color(rgba(color))
        .with_devtools(cfg!(debug_assertions))
        .with_default_context_menus(false)
        .with_browser_accelerator_keys(false)
        .with_navigation_handler(|url| is_allowed_navigation_url(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_custom_protocol("quivit-preview".into(), move |_, request| {
            let path = request.uri().path();
            let mut media_mime = None;
            let (status, content_type, body): (u16, &str, Cow<'static, [u8]>) = match path {
                "/" => (
                    200,
                    "text/html; charset=utf-8",
                    Cow::Borrowed(include_bytes!("preview_player.html")),
                ),
                "/preview_player.css" => {
                    let color = COLORREF(background.load(Ordering::Acquire));
                    (
                        200,
                        "text/css; charset=utf-8",
                        Cow::Owned(
                            include_str!("preview_player.css")
                                .replace("__BACKGROUND__", &css_color(color))
                                .replace("__FOREGROUND__", foreground(color))
                                .into_bytes(),
                        ),
                    )
                }
                "/preview_player.js" => (
                    200,
                    "text/javascript; charset=utf-8",
                    Cow::Borrowed(include_bytes!("preview_player.js")),
                ),
                "/media" => {
                    let media = active_media
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clone();
                    if let Some(media) = media {
                        media_mime = Some(media.mime);
                        (200, media.mime, Cow::Owned(media.bytes.to_vec()))
                    } else {
                        (404, "text/plain", Cow::Borrowed(b"Not found"))
                    }
                }
                _ => (404, "text/plain", Cow::Borrowed(b"Not found")),
            };
            wry::http::Response::builder()
                .status(status)
                .header("Content-Type", content_type)
                .header("Cache-Control", "no-store")
                .header(
                    "Content-Security-Policy",
                    csp_for_request(path, media_mime),
                )
                .header("X-Content-Type-Options", "nosniff")
                .body(body)
                .unwrap()
        })
        .with_url(&initial_url)
        .build_as_child(&parent)
        .map_err(|error| format!("Browser controller: {error}"))?;
    WEB_ENVIRONMENT.with(|slot| *slot.borrow_mut() = Some(view.environment()));
    Ok(view)
}

unsafe fn media_ready(hwnd: HWND, state: &Rc<WindowState>, ready_epoch: Option<usize>) {
    let current_epoch = state.load_epoch.load(Ordering::Acquire);
    let job = state.current_job();
    if job.is_cancelled() || ready_epoch.is_some_and(|epoch| epoch != current_epoch) {
        let _ = KillTimer(Some(hwnd), READY_TIMER);
        return;
    }
    if BROWSER_BUILDING.with(Cell::get) {
        SetTimer(Some(hwnd), READY_TIMER, 50, None);
        return;
    }
    let _ = KillTimer(Some(hwnd), READY_TIMER);
    let Some(result) = job.take_result() else {
        return;
    };
    let result = match result {
        Ok(Payload::Ico(image)) => {
            hide_webview(state);
            Bitmap::new(&image)
                .map(|bitmap| {
                    *state.bitmap.borrow_mut() = Some(bitmap);
                })
                .map_err(|error| error.to_string())
        }
        Ok(Payload::Media {
            bytes,
            mime,
            animated,
        }) => {
            state.bitmap.borrow_mut().take();
            *state
                .active_media
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(ActiveMedia { bytes, mime });

            let existing = state.webview.borrow().clone();
            if let Some(view) = existing {
                let color = COLORREF(state.background.load(Ordering::Acquire));
                let _ = view.set_background_color(rgba(color));
                let _ = view.evaluate_script(&background_script(color));
                resize_webview(hwnd, state);
                let _ = view.set_visible(true);
                state.webview_visible.set(true);
                let _ = view.evaluate_script(&reload_script(current_epoch, animated, mime));
                Ok(())
            } else {
                BROWSER_BUILDING.with(|busy| busy.set(true));
                let _building = BrowserBuild;
                create_webview(
                    hwnd,
                    state.active_media.clone(),
                    state.background.clone(),
                    current_epoch,
                    animated,
                    mime,
                )
                .map(|view| {
                    if !job.is_cancelled()
                        && state.load_epoch.load(Ordering::Acquire) == current_epoch
                    {
                        let previous = state.webview.borrow_mut().replace(Rc::new(view));
                        drop(previous);
                        state.webview_visible.set(true);
                        resize_webview(hwnd, state);
                    } else {
                        drop(view);
                    }
                })
            }
        }
        Err(error) => {
            hide_webview(state);
            state.bitmap.borrow_mut().take();
            Err(error)
        }
    };
    if job.is_cancelled() || state.load_epoch.load(Ordering::Acquire) != current_epoch {
        return;
    }
    match result {
        Ok(()) => {
            state.message.borrow_mut().clear();
            log_event("image preview ready");
        }
        Err(error) => {
            hide_webview(state);
            log_error(&format!("image preview error: {error}"));
            *state.message.borrow_mut() = format!("Unable to display this preview: {error}")
                .encode_utf16()
                .collect();
        }
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn resize_webview(hwnd: HWND, state: &WindowState) {
    let view = state.webview.borrow().clone();
    if let Some(view) = view {
        let mut area = RECT::default();
        let _ = GetClientRect(hwnd, &mut area);
        let _ = view.set_bounds(webview_bounds(area, 0));
    }
}

unsafe fn paint_content(hdc: HDC, area: RECT, state: &WindowState) {
    let color = COLORREF(state.background.load(Ordering::Acquire));
    let bitmap = state.bitmap.borrow();
    let mut message = state.message.borrow_mut();
    let fill_background = |target| {
        SetDCBrushColor(target, color);
        FillRect(target, &area, HBRUSH(GetStockObject(DC_BRUSH).0));
    };
    if bitmap.is_none() && message.is_empty() {
        fill_background(hdc);
        return;
    }
    paint_buffered(hdc, area, |buffer| {
        fill_background(buffer);
        if let Some(bitmap) = bitmap.as_ref() {
            bitmap.paint(buffer, area);
        } else {
            SetBkMode(buffer, TRANSPARENT);
            SetTextColor(buffer, foreground_colorref(color));
            let mut text_area = area;
            text_area.left += 16;
            text_area.right -= 16;
            text_area.top += 24;
            DrawTextW(
                buffer,
                &mut message,
                &mut text_area,
                DT_CENTER | DT_NOPREFIX | DT_WORDBREAK,
            );
        }
    });
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowState;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    // WebView calls can pump messages that unload this same pane.
    Rc::increment_strong_count(pointer);
    let state = Rc::from_raw(pointer);
    if matches!(
        message,
        WM_MEDIA_READY | WM_BACKGROUND | WM_FOCUS | WM_RELOAD | WM_UNLOAD
    ) && lparam.0 as usize != state.id
    {
        return LRESULT(0);
    }
    if message == WM_MEDIA_READY {
        media_ready(hwnd, &state, Some(wparam.0));
        return LRESULT(0);
    }
    if message == WM_TIMER && wparam.0 == READY_TIMER {
        media_ready(hwnd, &state, None);
        return LRESULT(0);
    }
    match message {
        WM_RELOAD => {
            if wparam.0 != state.load_epoch.load(Ordering::Acquire) {
                return LRESULT(0);
            }
            state.bitmap.borrow_mut().take();
            state.message.borrow_mut().clear();
            if state.webview_visible.get() {
                let view = state.webview.borrow().clone();
                if let Some(view) = view {
                    let _ = view.evaluate_script(RESET_SCRIPT);
                }
            }
            if wparam.0 != state.load_epoch.load(Ordering::Acquire) {
                return LRESULT(0);
            }
            let _ = KillTimer(Some(hwnd), READY_TIMER);
            let color = COLORREF(state.background.load(Ordering::Acquire));
            apply_background(hwnd, &state, color);
            if wparam.0 != state.load_epoch.load(Ordering::Acquire) {
                return LRESULT(0);
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_UNLOAD => {
            if wparam.0 != state.load_epoch.load(Ordering::Acquire) {
                return LRESULT(0);
            }
            hide_webview(&state);
            if wparam.0 != state.load_epoch.load(Ordering::Acquire) {
                return LRESULT(0);
            }
            state.bitmap.borrow_mut().take();
            state.message.borrow_mut().clear();
            let _ = KillTimer(Some(hwnd), READY_TIMER);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_BACKGROUND => {
            apply_background(hwnd, &state, COLORREF(wparam.0 as u32));
            LRESULT(0)
        }
        WM_FOCUS => {
            let view = if state.webview_visible.get() {
                state.webview.borrow().clone()
            } else {
                None
            };
            if let Some(view) = view {
                let _ = view.focus();
            } else {
                let _ = SetFocus(Some(hwnd));
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            resize_webview(hwnd, &state);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            if !hdc.0.is_null() {
                let mut area = RECT::default();
                let _ = GetClientRect(hwnd, &mut area);
                paint_content(hdc, area, &state);
            }
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let _ = KillTimer(Some(hwnd), READY_TIMER);
            state.hwnd.store(0, Ordering::Release);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
#[path = "../../../tests/previews_image_pane_tests.rs"]
mod tests;
