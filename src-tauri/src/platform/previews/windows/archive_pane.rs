use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
};

use windows::{
    core::{Error, Result, PCWSTR},
    Win32::{
        Foundation::{E_NOINTERFACE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{DeleteObject, InvalidateRect, HFONT, HGDIOBJ, LOGFONTW},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, GetClientRect, GetWindowLongPtrW, LoadCursorW,
                PostMessageW, RegisterClassW, SetWindowLongPtrW, CREATESTRUCTW, CS_DBLCLKS,
                GWLP_USERDATA, IDC_ARROW, WINDOW_EX_STYLE, WM_CAPTURECHANGED, WM_ERASEBKGND,
                WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SIZE, WNDCLASSW, WS_CHILD,
                WS_CLIPSIBLINGS, WS_VISIBLE,
            },
        },
    },
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

use super::{
    archive_render::{paint_now, paint_preview},
    archive_tree::{
        compute_scrollbar, hit_test_archive, visible_row_count, ArchiveHit, ArchivePreview,
        ScrollbarPart,
    },
    icon_cache::{create_default_ui_font, IconCache},
    log::{log_error, log_event},
    theme::Theme,
};

const PREVIEW_CLASS_NAME: &[u16] = &[
    81, 117, 105, 118, 105, 84, 80, 114, 101, 118, 105, 101, 119, 80, 97, 110, 101, 0,
];
const WM_MOUSELEAVE: u32 = 0x02A3;
const TME_LEAVE: u32 = 0x00000002;
const WM_APP_PREVIEW_DONE: u32 = 0x8002;

#[repr(C)]
struct TRACKMOUSEEVENT {
    cb_size: u32,
    flags: u32,
    hwnd_track: HWND,
    hover_time: u32,
}

extern "system" {
    fn TrackMouseEvent(lp_event_track: *mut TRACKMOUSEEVENT) -> i32;
}

static PREVIEW_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
static PREVIEW_JOBS: OnceLock<Mutex<HashMap<isize, Arc<PreviewJob>>>> = OnceLock::new();
static LIST_WORKER: OnceLock<Arc<LatestWinsQueue<ArchiveListRequest>>> = OnceLock::new();

pub(super) enum PreviewContent {
    Archive(ArchivePreview),
    Message(String),
}

#[derive(Clone, Copy)]
pub(super) struct ScrollbarDrag {
    pub start_y: i32,
    pub start_scroll: usize,
}

pub(super) struct PreviewPane {
    pub hwnd: HWND,
    pub theme: Theme,
    pub content: PreviewContent,
    pub epoch: u64,
    pub font: HFONT,
    pub icon_cache: IconCache,
    pub display_name: String,
    pub dragging_scrollbar: Option<ScrollbarDrag>,
    pub hovered_item: Option<usize>,
    pub hovered_chevron: Option<usize>,
    pub hovered_scrollbar_part: Option<ScrollbarPart>,
    pub mouse_tracked: bool,
    pub text_scratch: Vec<u16>,
}

impl Drop for PreviewPane {
    fn drop(&mut self) {
        if !self.font.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
            }
        }
    }
}

impl PreviewPane {
    pub(super) fn loading(
        theme: Theme,
        epoch: u64,
        custom_font: Option<LOGFONTW>,
        display_name: String,
    ) -> Self {
        let font = create_default_ui_font(custom_font.as_ref());
        Self {
            hwnd: HWND(std::ptr::null_mut()),
            theme,
            content: PreviewContent::Message(String::new()),
            epoch,
            font,
            icon_cache: IconCache::new(),
            display_name,
            dragging_scrollbar: None,
            hovered_item: None,
            hovered_chevron: None,
            hovered_scrollbar_part: None,
            mouse_tracked: false,
            text_scratch: Vec::with_capacity(64),
        }
    }

    pub(super) fn update_font(&mut self, custom: Option<LOGFONTW>) {
        let new_font = create_default_ui_font(custom.as_ref());
        if !self.font.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
            }
        }
        self.font = new_font;
    }
}

// One in-flight listing per child window. The worker stores its result here
// and wakes the pump; a newer preview for a recycled window handle can never
// apply a stale result because epochs mismatch and cancelled jobs skip I/O.
pub(super) struct PreviewJob {
    epoch: u64,
    cancelled: AtomicBool,
    result: Mutex<Option<PreviewContent>>,
}

impl PreviewJob {
    pub(super) fn new(epoch: u64) -> Self {
        Self {
            epoch,
            cancelled: AtomicBool::new(false),
            result: Mutex::new(None),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

fn preview_jobs() -> &'static Mutex<HashMap<isize, Arc<PreviewJob>>> {
    PREVIEW_JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn register_job(hwnd: HWND, job: Arc<PreviewJob>) {
    let mut jobs = preview_jobs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(previous) = jobs.insert(hwnd.0 as isize, job) {
        previous.cancel();
    }
}

pub(super) fn unregister_job(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let mut jobs = preview_jobs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(job) = jobs.remove(&(hwnd.0 as isize)) {
        job.cancel();
    }
}

struct LatestWinsState<T> {
    pending: Option<T>,
    closed: bool,
}

struct LatestWinsQueue<T> {
    state: Mutex<LatestWinsState<T>>,
    wake: Condvar,
}

impl<T> LatestWinsQueue<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(LatestWinsState {
                pending: None,
                closed: false,
            }),
            wake: Condvar::new(),
        }
    }

    /// Replaces any unstarted pending item so rapid navigation never builds
    /// a backlog of stale archive listings.
    fn push(&self, item: T) -> Option<T> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let replaced = guard.pending.replace(item);
        drop(guard);
        self.wake.notify_one();
        replaced
    }

    fn pop_blocking(&self) -> Option<T> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(item) = guard.pending.take() {
                return Some(item);
            }
            if guard.closed {
                return None;
            }
            guard = self
                .wake
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    #[cfg(test)]
    fn close(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        drop(guard);
        self.wake.notify_all();
    }
}

struct ArchiveListRequest {
    path: PathBuf,
    epoch: u64,
    display_name: String,
    job: Arc<PreviewJob>,
    child_addr: isize,
}

fn process_archive_request(request: ArchiveListRequest) {
    if request.job.is_cancelled() {
        log_event("preview worker skipped cancelled request");
        return;
    }
    log_event("preview worker start");
    let content = match crate::archives::list_archive_names(&request.path.to_string_lossy()) {
        Ok(files) => {
            log_event(&format!("preview listed {} entries", files.len()));
            PreviewContent::Archive(ArchivePreview::from_listed(
                request.path,
                files,
                request.display_name,
            ))
        }
        Err(error) => PreviewContent::Message(format!("Unable to open this archive: {error}")),
    };
    if request.job.is_cancelled() {
        log_event("preview worker discarded superseded result");
        return;
    }
    {
        let mut guard = request
            .job
            .result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if request.job.is_cancelled() || request.job.epoch != request.epoch {
            log_event("preview worker discarded superseded result");
            return;
        }
        *guard = Some(content);
    }
    let child = HWND(request.child_addr as *mut std::ffi::c_void);
    let posted = unsafe { PostMessageW(Some(child), WM_APP_PREVIEW_DONE, WPARAM(0), LPARAM(0)) };
    log_event(&format!("preview worker done posted={}", posted.is_ok()));
}

/// Queues one archive listing on the single latest-wins background worker.
/// Any unstarted previous request is superseded before touching disk.
pub(super) fn enqueue_preview_list(
    path: PathBuf,
    epoch: u64,
    display_name: String,
    job: Arc<PreviewJob>,
    child_addr: isize,
) {
    let queue = LIST_WORKER.get_or_init(|| {
        let queue = Arc::new(LatestWinsQueue::<ArchiveListRequest>::new());
        let worker_queue = queue.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("quivit-preview-list".into())
            .spawn(move || {
                while let Some(request) = worker_queue.pop_blocking() {
                    process_archive_request(request);
                }
            })
        {
            log_error(&format!("preview worker thread spawn failed: {error}"));
        }
        queue
    });
    if let Some(replaced) = queue.push(ArchiveListRequest {
        path,
        epoch,
        display_name,
        job,
        child_addr,
    }) {
        replaced.job.cancel();
        log_event("preview worker replaced queued request");
    }
}

fn module_instance() -> HINSTANCE {
    unsafe {
        GetModuleHandleW(None)
            .map(|handle| handle.into())
            .unwrap_or_default()
    }
}

pub(super) fn create_preview_child(
    parent: HWND,
    rect: RECT,
    pane: &mut PreviewPane,
) -> Result<HWND> {
    register_preview_class().map_err(|error| {
        log_error(&format!("register class failed: {error}"));
        error
    })?;
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(PREVIEW_CLASS_NAME.as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
            rect.left,
            rect.top,
            (rect.right - rect.left).max(0),
            (rect.bottom - rect.top).max(0),
            Some(parent),
            None,
            Some(module_instance()),
            Some((pane as *mut PreviewPane).cast()),
        )?
    };
    if hwnd.0.is_null() {
        log_error("create child returned null hwnd");
        return Err(Error::from(E_NOINTERFACE));
    }
    pane.hwnd = hwnd;
    Ok(hwnd)
}

fn register_preview_class() -> Result<()> {
    if PREVIEW_CLASS_REGISTERED.get().is_some() {
        return Ok(());
    }
    let class = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(preview_window_proc),
        hInstance: module_instance(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: PCWSTR(PREVIEW_CLASS_NAME.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        let code = unsafe { windows::Win32::Foundation::GetLastError().0 };
        log_error(&format!("RegisterClassW failed code={code}"));
        return Err(Error::from(E_NOINTERFACE));
    }
    let _ = PREVIEW_CLASS_REGISTERED.set(());
    log_event("preview class registered");
    Ok(())
}

unsafe extern "system" fn preview_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let pane_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PreviewPane;
    if pane_ptr.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    if message == WM_NCDESTROY {
        // Cancel and remove any in-flight listing job before zeroing pane.hwnd,
        // and clear GWLP_USERDATA before handing back to DefWindowProcW so no
        // subsequent message can dereference a destroyed PreviewPane.
        unregister_job(hwnd);
        (*pane_ptr).hwnd = HWND(std::ptr::null_mut());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let pane = &mut *pane_ptr;

    match message {
        WM_PAINT => {
            paint_preview(hwnd, pane);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            clamp_scroll(hwnd, pane);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(hwnd));
            handle_lbutton_down(hwnd, pane, lparam);
            clamp_scroll(hwnd, pane);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let _ = SetFocus(Some(hwnd));
            handle_lbutton_dblclk(hwnd, pane, lparam);
            clamp_scroll(hwnd, pane);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !pane.mouse_tracked {
                let mut tme = TRACKMOUSEEVENT {
                    cb_size: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    flags: TME_LEAVE,
                    hwnd_track: hwnd,
                    hover_time: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                pane.mouse_tracked = true;
            }
            handle_mouse_move(hwnd, pane, lparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            pane.mouse_tracked = false;
            let mut changed = false;
            if pane.hovered_item.is_some() {
                pane.hovered_item = None;
                changed = true;
            }
            if pane.hovered_chevron.is_some() {
                pane.hovered_chevron = None;
                changed = true;
            }
            if pane.hovered_scrollbar_part.is_some() {
                pane.hovered_scrollbar_part = None;
                changed = true;
            }
            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if pane.dragging_scrollbar.is_some() {
                pane.dragging_scrollbar = None;
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if pane.dragging_scrollbar.is_some() {
                pane.dragging_scrollbar = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            handle_wheel(pane, wparam);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            handle_key(pane, wparam.0 as u32);
            clamp_scroll(hwnd, pane);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_APP_PREVIEW_DONE => {
            log_event("preview done received");
            let content = preview_jobs()
                .lock()
                .ok()
                .and_then(|map| map.get(&(hwnd.0 as isize)).cloned())
                .and_then(|job| {
                    if job.is_cancelled() || job.epoch != pane.epoch {
                        return None;
                    }
                    job.result.lock().ok().and_then(|mut guard| guard.take())
                });
            if let Some(content) = content {
                pane.content = content;
                paint_now(hwnd, pane);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn clamp_scroll(hwnd: HWND, pane: &mut PreviewPane) {
    let PreviewContent::Archive(archive) = &mut pane.content else {
        return;
    };
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let visible_count = visible_row_count(client);
    let rows = archive.visible_rows();
    let max_scroll = rows.len().saturating_sub(visible_count);
    if archive.scroll > max_scroll {
        archive.scroll = max_scroll;
    }
}

fn handle_lbutton_down(hwnd: HWND, pane: &mut PreviewPane, lparam: LPARAM) {
    let y = ((lparam.0 as u32 >> 16) & 0xffff) as i16 as i32;
    let x = (lparam.0 as u32 & 0xffff) as i16 as i32;
    let PreviewContent::Archive(archive) = &mut pane.content else {
        return;
    };
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let scrollbar = compute_scrollbar(client, archive.visible_rows().len(), archive.scroll);
    match hit_test_archive(archive, client, scrollbar.as_ref(), x, y) {
        Some(ArchiveHit::Row { node_id, .. }) => archive.activate(node_id),
        Some(ArchiveHit::Scrollbar(part)) => {
            let Some(sb) = scrollbar else {
                return;
            };
            match part {
                ScrollbarPart::UpArrow => archive.scroll = archive.scroll.saturating_sub(1),
                ScrollbarPart::DownArrow => {
                    archive.scroll = (archive.scroll + 1).min(sb.max_scroll);
                }
                ScrollbarPart::Thumb => {
                    pane.dragging_scrollbar = Some(ScrollbarDrag {
                        start_y: y,
                        start_scroll: archive.scroll,
                    });
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                }
                ScrollbarPart::Track => {
                    let page = visible_row_count(client).max(1);
                    if y < sb.thumb.top && y > sb.up_btn.bottom {
                        archive.scroll = archive.scroll.saturating_sub(page);
                    } else if y > sb.thumb.bottom && y < sb.down_btn.top {
                        archive.scroll = (archive.scroll + page).min(sb.max_scroll);
                    }
                }
            }
        }
        None => archive.selected = None,
    }
}

fn handle_lbutton_dblclk(hwnd: HWND, pane: &mut PreviewPane, lparam: LPARAM) {
    let y = ((lparam.0 as u32 >> 16) & 0xffff) as i16 as i32;
    let x = (lparam.0 as u32 & 0xffff) as i16 as i32;
    let PreviewContent::Archive(archive) = &mut pane.content else {
        return;
    };
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let scrollbar = compute_scrollbar(client, archive.visible_rows().len(), archive.scroll);
    let Some(ArchiveHit::Row { node_id, chevron }) =
        hit_test_archive(archive, client, scrollbar.as_ref(), x, y)
    else {
        return;
    };
    if !chevron && archive.nodes.get(node_id).is_some_and(|node| node.is_file) {
        archive.selected = Some(node_id);
        open_item_in_app(archive, node_id);
    } else {
        archive.activate(node_id);
    }
}

fn handle_mouse_move(hwnd: HWND, pane: &mut PreviewPane, lparam: LPARAM) {
    let PreviewContent::Archive(archive) = &mut pane.content else {
        return;
    };
    let y = ((lparam.0 as u32 >> 16) & 0xffff) as i16 as i32;
    let x = (lparam.0 as u32 & 0xffff) as i16 as i32;
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    if let Some(drag) = pane.dragging_scrollbar {
        if let Some(sb) = compute_scrollbar(client, archive.visible_rows().len(), drag.start_scroll)
        {
            let delta_y = y - drag.start_y;
            let travel = (sb.track_height - sb.thumb_height).max(1);
            let delta_scroll =
                (delta_y as f64 * sb.max_scroll as f64 / travel as f64).round() as isize;
            let new_scroll = (drag.start_scroll as isize + delta_scroll)
                .clamp(0, sb.max_scroll as isize) as usize;
            if new_scroll != archive.scroll {
                archive.scroll = new_scroll;
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
        }
        return;
    }

    let scrollbar = compute_scrollbar(client, archive.visible_rows().len(), archive.scroll);
    let (new_sb_part, new_item, new_chevron) =
        match hit_test_archive(archive, client, scrollbar.as_ref(), x, y) {
            Some(ArchiveHit::Scrollbar(part)) => (Some(part), None, None),
            Some(ArchiveHit::Row { node_id, chevron }) => {
                (None, Some(node_id), chevron.then_some(node_id))
            }
            None => (None, None, None),
        };

    if new_sb_part != pane.hovered_scrollbar_part
        || new_item != pane.hovered_item
        || new_chevron != pane.hovered_chevron
    {
        pane.hovered_scrollbar_part = new_sb_part;
        pane.hovered_item = new_item;
        pane.hovered_chevron = new_chevron;
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

fn handle_wheel(pane: &mut PreviewPane, wparam: WPARAM) {
    let PreviewContent::Archive(archive) = &mut pane.content else {
        return;
    };
    let delta = ((wparam.0 >> 16) & 0xffff) as i16;
    let rows = archive.visible_rows();
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(pane.hwnd, &mut client);
    }
    let visible_count = visible_row_count(client);
    let max_scroll = rows.len().saturating_sub(visible_count);

    if delta > 0 {
        archive.scroll = archive.scroll.saturating_sub(3);
    } else if delta < 0 {
        archive.scroll = (archive.scroll + 3).min(max_scroll);
    }
}

fn handle_key(pane: &mut PreviewPane, key: u32) {
    let PreviewContent::Archive(archive) = &mut pane.content else {
        return;
    };
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(pane.hwnd, &mut client);
    }
    let visible_count = visible_row_count(client);

    match key {
        0x26 => archive.move_selection(-1, visible_count), // VK_UP
        0x28 => archive.move_selection(1, visible_count),  // VK_DOWN
        0x21 => archive.move_selection(-(visible_count.max(1) as isize), visible_count), // VK_PRIOR
        0x22 => archive.move_selection(visible_count.max(1) as isize, visible_count),    // VK_NEXT
        0x24 => archive.move_selection(-(archive.nodes.len() as isize), visible_count),  // VK_HOME
        0x23 => archive.move_selection(archive.nodes.len() as isize, visible_count),     // VK_END
        0x0d => {
            if let Some(selected) = archive.selected {
                if let Some(node) = archive.nodes.get(selected) {
                    if node.is_file {
                        open_item_in_app(archive, selected);
                    } else {
                        archive.activate(selected);
                    }
                }
            }
        }
        0x27 => {
            // VK_RIGHT: expand folder if collapsed, or move down
            if let Some(selected) = archive.selected {
                if let Some(node) = archive.nodes.get(selected) {
                    if !node.is_file && !node.children.is_empty() {
                        if !node.expanded {
                            archive.set_expanded(selected, true);
                        } else {
                            archive.move_selection(1, visible_count);
                        }
                    }
                }
            }
        }
        0x25 => {
            // VK_LEFT: collapse folder if expanded
            if let Some(selected) = archive.selected {
                archive.set_expanded(selected, false);
            }
        }
        _ => {}
    }
}

fn find_quivit_app_exe() -> Option<PathBuf> {
    match crate::platform::direct_open::selected_exe() {
        Ok(Some(selected)) => return Some(selected),
        Err(error) => {
            log_error(&format!("find_quivit_app_exe failed: {error}"));
            return None;
        }
        Ok(None) => {}
    }

    if let Ok(current) = std::env::current_exe() {
        let file_name = current.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !file_name.eq_ignore_ascii_case("quivit-previews.exe") && current.exists() {
            return Some(current);
        }
    }

    let host_path = crate::platform::previews::resolve_previews_host_path();
    let sidecar_path = crate::platform::previews::host::sidecar_path_for(&host_path);
    if let Some(sidecar) = crate::platform::previews::host::read_sidecar(&sidecar_path) {
        if let Some(app_path) = sidecar.app_path {
            let path = PathBuf::from(app_path);
            if path.exists() {
                return Some(path);
            }
        }
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let candidates = [
        r"Software\Classes\Applications\quivit.exe\shell\open\command",
        r"Software\Classes\QuiviT.zip\shell\open\command",
    ];
    for subkey in candidates {
        if let Ok(key) = hkcu.open_subkey(subkey) {
            if let Ok(val) = key.get_value::<String, _>("") {
                let trimmed = val.trim();
                let exe_str = if trimmed.starts_with('"') {
                    trimmed
                        .trim_start_matches('"')
                        .split('"')
                        .next()
                        .unwrap_or("")
                } else {
                    trimmed.split_whitespace().next().unwrap_or("")
                };
                let path = PathBuf::from(exe_str);
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }

    std::env::current_exe().ok()
}

fn open_item_in_app(archive: &ArchivePreview, node_id: usize) {
    let Some(node) = archive.nodes.get(node_id) else {
        return;
    };
    if !node.is_file {
        return;
    }

    let archive_path = archive.target_archive_path();
    let target_arg = format!("{}|{}", archive_path.to_string_lossy(), node.path);

    let Some(app_exe) = find_quivit_app_exe() else {
        log_error(&format!(
            "open_item_in_app failed: could not locate app exe for target={target_arg}"
        ));
        return;
    };

    log_event(&format!(
        "open_item_in_app exe={} target={target_arg}",
        app_exe.display()
    ));

    let mut cmd = std::process::Command::new(&app_exe);
    if let Some(parent) = app_exe.parent() {
        cmd.current_dir(parent);
    }
    cmd.arg(&target_arg);

    match cmd.spawn() {
        Ok(_) => log_event("open_item_in_app spawned successfully"),
        Err(err) => log_error(&format!("open_item_in_app spawn error: {err}")),
    }
}

#[cfg(test)]
#[path = "../../../tests/previews_archive_pane_tests.rs"]
mod tests;
