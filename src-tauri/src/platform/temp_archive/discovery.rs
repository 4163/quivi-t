use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::{matcher, parsers, CandidateArchive, TempEngine};

#[derive(Debug, Clone)]
pub(super) struct WindowInfo {
    pub(super) hwnd: isize,
    pub(super) pid: u32,
    pub(super) class_name: String,
    pub(super) title: String,
}

pub(super) fn engine_enumerates_windows(engine: &TempEngine) -> bool {
    !matches!(engine, TempEngine::WinZip { .. })
}

pub(super) fn select_sevenzip_live_candidates(
    creator_pid_low12: Option<u16>,
    live_candidates: Vec<(u32, CandidateArchive)>,
) -> Vec<CandidateArchive> {
    let mut all = Vec::new();
    let mut matched = Vec::new();

    for (pid, candidate) in live_candidates {
        if creator_pid_low12.is_some_and(|expected| ((pid as u16) & 0x0fff) == expected) {
            matched.push(candidate.clone());
        }
        all.push(candidate);
    }

    if !matched.is_empty() {
        matched
    } else if creator_pid_low12.is_some() {
        Vec::new()
    } else {
        all
    }
}

fn normalize_dir_key(dir: &Path) -> PathBuf {
    let raw = dir.to_string_lossy();
    let trimmed = raw.trim_end_matches(&['\\', '/'][..]);
    let normalized = if trimmed.is_empty() {
        raw.as_ref()
    } else {
        trimmed
    };
    PathBuf::from(normalized.to_lowercase())
}

pub(super) fn scan_folder_archives(
    dir: &Path,
    scanned_dirs: &mut HashSet<PathBuf>,
    candidates: &mut Vec<CandidateArchive>,
) -> bool {
    if !scanned_dirs.insert(normalize_dir_key(dir)) {
        return false;
    }

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !parsers::is_supported_archive(Path::new(&name)) {
                continue;
            }
            let p = entry.path();
            if p.is_file() {
                candidates.push(CandidateArchive::new(p));
            }
        }
    }

    true
}

pub(super) fn inspect_windows_for_engine<FWinRar, F7z, FNanaZip, FBandi>(
    engine: &TempEngine,
    windows: &[WindowInfo],
    candidates: &mut Vec<CandidateArchive>,
    mut winrar_addr: FWinRar,
    mut sevenzip_addr: F7z,
    mut nanazip_uia: FNanaZip,
    mut bandizip_tree: FBandi,
) where
    FWinRar: FnMut(isize) -> Option<String>,
    F7z: FnMut(isize) -> Option<(String, Option<String>)>,
    FNanaZip: FnMut(isize) -> Option<String>,
    FBandi: FnMut(isize) -> (Option<String>, Option<usize>),
{
    match engine {
        TempEngine::Bandizip { .. } => {
            for win in windows {
                let is_bandizip = win.class_name.to_ascii_lowercase().contains("bandizip")
                    || win.class_name == "Arkview"
                    || win.title.contains("Bandizip");
                if !is_bandizip {
                    continue;
                }

                let (known_sub, sub_idx) = bandizip_tree(win.hwnd);
                if let Some(mut cand) = parsers::parse_bandizip_window_title(&win.title) {
                    cand.known_subfolder = known_sub.clone();
                    cand.subfolder_index = sub_idx;
                    candidates.push(cand);
                }
                if let Some(arc_name) = parsers::parse_bandizip_archive_name(&win.title) {
                    for cand in candidates.iter_mut() {
                        if cand
                            .path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case(&arc_name))
                        {
                            if known_sub.is_some() {
                                cand.known_subfolder = known_sub.clone();
                            }
                            if sub_idx.is_some() {
                                cand.subfolder_index = sub_idx;
                            }
                        }
                    }
                }
            }
        }

        TempEngine::WinRar {
            pid: engine_pid, ..
        } => {
            for win in windows {
                let is_winrar = win.class_name.eq_ignore_ascii_case("winrarwindow")
                    || win.title.to_ascii_lowercase().contains("winrar");
                if !is_winrar {
                    continue;
                }

                let parsed_title = parsers::parse_winrar_path_and_subfolder(&win.title, true);
                let known_sub = winrar_addr(win.hwnd)
                    .or_else(|| parsed_title.as_ref().map(|(_, sub)| sub.clone()));

                if let Some((arc_str, _)) = parsed_title {
                    let arc_p = PathBuf::from(&arc_str);
                    if arc_p.is_file() {
                        candidates.push(CandidateArchive::with_subfolder(arc_p, known_sub.clone()));
                    }
                }

                if win.pid == *engine_pid && known_sub.is_some() {
                    for cand in candidates.iter_mut() {
                        if cand.known_subfolder.is_none() {
                            cand.known_subfolder = known_sub.clone();
                        }
                    }
                }
            }
        }

        TempEngine::SevenZip {
            creator_pid_low12, ..
        } => {
            let mut live_candidates = Vec::new();

            for win in windows {
                let is_7z_or_nanazip = win.class_name == "FM"
                    || win.class_name == "7-Zip::FM"
                    || win.class_name.contains("7-Zip")
                    || win.class_name.contains("FileManager")
                    || win.class_name.contains("NanaZip")
                    || win.title.contains("7-Zip")
                    || win.title.contains("NanaZip");
                if !is_7z_or_nanazip {
                    continue;
                }

                let win_info = sevenzip_addr(win.hwnd)
                    .or_else(|| {
                        if win.class_name.contains("NanaZip")
                            || win.class_name.contains("FileManager")
                        {
                            nanazip_uia(win.hwnd)
                                .and_then(|addr| parsers::parse_7z_window_title(&addr))
                        } else {
                            None
                        }
                    })
                    .or_else(|| parsers::parse_7z_window_title(&win.title));

                let Some((arc_str, known_sub)) = win_info else {
                    continue;
                };

                let p = PathBuf::from(&arc_str);
                if p.is_file() {
                    live_candidates.push((win.pid, CandidateArchive::with_subfolder(p, known_sub)));
                    continue;
                }

                let arc_file_name = p.file_name().and_then(|n| n.to_str()).unwrap_or(&arc_str);
                for cand in candidates.iter() {
                    if cand
                        .path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(arc_file_name))
                    {
                        live_candidates.push((
                            win.pid,
                            CandidateArchive::with_subfolder(cand.path.clone(), known_sub.clone()),
                        ));
                    }
                }
            }

            candidates.extend(select_sevenzip_live_candidates(
                *creator_pid_low12,
                live_candidates,
            ));
        }

        TempEngine::PeaZip { .. } => {
            for win in windows {
                if let Some(cand) = parsers::parse_peazip_window_title(&win.title) {
                    candidates.push(cand);
                }
            }
        }

        TempEngine::WindowsExplorer {
            archive_filename, ..
        } => {
            for win in windows {
                if win.class_name != "CabinetWClass" || win.title.is_empty() {
                    continue;
                }
                let p = PathBuf::from(&win.title);
                if p.is_dir() {
                    let target = p.join(archive_filename);
                    if target.is_file() {
                        candidates.push(CandidateArchive::new(target));
                    }
                } else if p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(archive_filename))
                {
                    candidates.push(CandidateArchive::new(p));
                }
            }
        }

        TempEngine::WinZip { .. } => {}
    }
}

pub(super) fn collect_candidates(engine: &TempEngine) -> Vec<CandidateArchive> {
    let mut candidates = Vec::new();

    #[cfg(windows)]
    {
        let mut scanned_dirs = HashSet::new();
        collect_engine_history_candidates(engine, &mut scanned_dirs, &mut candidates);

        if engine_enumerates_windows(engine) {
            let windows = enumerate_top_level_windows();
            inspect_windows_for_engine(
                engine,
                &windows,
                &mut candidates,
                get_winrar_address_bar,
                get_7z_address_bar,
                get_nanazip_address_bar,
                get_bandizip_tree_state,
            );
        }
    }

    let filtered = matcher::filter_candidates_for_engine(engine, candidates);
    matcher::deduplicate_candidate_archives(engine, filtered)
}

#[cfg(windows)]
fn collect_engine_history_candidates(
    engine: &TempEngine,
    scanned_dirs: &mut HashSet<PathBuf>,
    candidates: &mut Vec<CandidateArchive>,
) {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    // History candidates keep known_subfolder: None because they reflect past navigation.
    match engine {
        TempEngine::WinRar { .. } => {
            if let Ok(key) = hkcu.open_subkey("Software\\WinRAR\\ArcHistory") {
                for i in 0..10 {
                    if let Ok(path_str) = key.get_value::<String, _>(&i.to_string()) {
                        let p = PathBuf::from(&path_str);
                        if p.is_file() {
                            let parent = p.parent().map(|d| d.to_path_buf());
                            candidates.push(CandidateArchive::new(p));
                            if let Some(par) = parent {
                                scan_folder_archives(&par, scanned_dirs, candidates);
                            }
                        }
                    }
                }
            }
        }

        TempEngine::Bandizip { .. } => {
            if let Ok(key) = hkcu.open_subkey("Software\\Bandizip") {
                for i in 0..10 {
                    let name = format!("RecentArchive{i}");
                    if let Ok(path_str) = key.get_value::<String, _>(&name) {
                        let p = PathBuf::from(&path_str);
                        if p.is_file() {
                            let parent = p.parent().map(|d| d.to_path_buf());
                            candidates.push(CandidateArchive::new(p));
                            if let Some(par) = parent {
                                scan_folder_archives(&par, scanned_dirs, candidates);
                            }
                        }
                    }
                }
            }
        }

        TempEngine::SevenZip { .. } => {
            if let Ok(key) = hkcu.open_subkey("Software\\7-Zip\\FM") {
                if let Ok(val) = key.get_raw_value("FolderHistory") {
                    parsers::parse_7z_folder_history(&val.bytes, candidates);
                }
                for panel in &["PanelPath0", "PanelPath1"] {
                    if let Ok(path_str) = key.get_value::<String, _>(panel) {
                        let p = PathBuf::from(path_str.trim_matches(&['\\', '/'][..]));
                        if p.is_dir() {
                            scan_folder_archives(&p, scanned_dirs, candidates);
                        } else if p.is_file() {
                            candidates.push(CandidateArchive::new(p));
                        }
                    }
                }
            }
            collect_nanazip_package_archives(candidates);
        }

        TempEngine::PeaZip { .. } => {
            collect_peazip_conf_archives(scanned_dirs, candidates);
        }

        TempEngine::WinZip { .. } => {
            if let Ok(key) =
                hkcu.open_subkey("Software\\Nico Mak Computing\\WinZip\\WinZip\\mru\\archives")
            {
                for i in 0..10 {
                    if let Ok(path_str) = key.get_value::<String, _>(&i.to_string()) {
                        let p = PathBuf::from(&path_str);
                        if p.is_file() {
                            candidates.push(CandidateArchive::new(p));
                        }
                    }
                }
            }
        }

        TempEngine::WindowsExplorer {
            archive_filename, ..
        } => {
            collect_user_folder_candidates(archive_filename, candidates);
        }
    }
}

#[cfg(windows)]
fn collect_peazip_conf_archives(
    scanned_dirs: &mut HashSet<PathBuf>,
    candidates: &mut Vec<CandidateArchive>,
) {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return;
    };
    let conf_path = Path::new(&appdata).join("PeaZip").join("conf.txt");
    let Ok(content) = std::fs::read_to_string(conf_path) else {
        return;
    };
    let mut take_next = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if take_next {
            let p = PathBuf::from(trimmed.trim_matches(&['\\', '/'][..]));
            if p.is_dir() {
                scan_folder_archives(&p, scanned_dirs, candidates);
            }
            break;
        }
        if trimmed.contains("[Initial dir for file/archive browser]") {
            take_next = true;
        }
    }
}

#[cfg(windows)]
fn collect_nanazip_package_archives(candidates: &mut Vec<CandidateArchive>) {
    let Ok(local_appdata) = std::env::var("LOCALAPPDATA") else {
        return;
    };
    let pkg_dir = Path::new(&local_appdata).join("Packages");
    let Ok(entries) = std::fs::read_dir(pkg_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().to_ascii_lowercase().contains("nanazip") {
            continue;
        }
        let user_dat = entry
            .path()
            .join("SystemAppData")
            .join("Helium")
            .join("User.dat");
        if let Ok(bytes) = std::fs::read(user_dat) {
            parsers::parse_7z_folder_history(&bytes, candidates);
        }
    }
}

#[cfg(windows)]
fn collect_user_folder_candidates(archive_filename: &str, candidates: &mut Vec<CandidateArchive>) {
    let Ok(profile) = std::env::var("USERPROFILE") else {
        return;
    };
    let root = Path::new(&profile);
    for sub in &["Downloads", "Desktop", "Documents"] {
        let target = root.join(sub).join(archive_filename);
        if target.is_file() {
            candidates.push(CandidateArchive::new(target));
        }
    }
}

#[cfg(windows)]
fn enumerate_top_level_windows() -> Vec<WindowInfo> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<WindowInfo>);
        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf);
        if title_len <= 0 {
            return BOOL(1);
        }

        let mut class_buf = [0u16; 256];
        let class_len = GetClassNameW(hwnd, &mut class_buf);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));

        let title = OsString::from_wide(&title_buf[..title_len as usize])
            .to_string_lossy()
            .into_owned();
        let class_name = if class_len > 0 {
            OsString::from_wide(&class_buf[..class_len as usize])
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        };

        list.push(WindowInfo {
            hwnd: hwnd.0 as isize,
            pid,
            class_name,
            title,
        });
        BOOL(1)
    }

    let mut list = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

#[cfg(windows)]
fn read_window_text_timeout(hwnd: windows::Win32::Foundation::HWND, timeout_ms: u32) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_GETTEXT,
    };

    let mut text_buf = [0u16; 512];
    let mut res: usize = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETTEXT,
            WPARAM(text_buf.len()),
            LPARAM(text_buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            timeout_ms,
            Some(&mut res),
        )
    };
    if sent.0 == 0 || res == 0 {
        return None;
    }

    let len = res.min(text_buf.len());
    Some(
        OsString::from_wide(&text_buf[..len])
            .to_string_lossy()
            .trim()
            .to_string(),
    )
}

#[cfg(windows)]
fn get_winrar_address_bar(hwnd: isize) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW};

    unsafe extern "system" fn find_edit(child: HWND, lparam: LPARAM) -> BOOL {
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(child, &mut class_buf);
        if len > 0 {
            let class_name = OsString::from_wide(&class_buf[..len as usize]);
            if class_name == "Edit" {
                *(lparam.0 as *mut HWND) = child;
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let parent = HWND(hwnd as *mut core::ffi::c_void);
    let mut edit_hwnd = HWND(std::ptr::null_mut());
    unsafe {
        let _ = EnumChildWindows(
            Some(parent),
            Some(find_edit),
            LPARAM(&mut edit_hwnd as *mut _ as isize),
        );
    }
    if edit_hwnd.0.is_null() {
        return None;
    }

    let text = read_window_text_timeout(edit_hwnd, 100)?;
    parsers::parse_winrar_address_text(&text)
}

#[cfg(windows)]
fn get_7z_address_bar(hwnd: isize) -> Option<(String, Option<String>)> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW};

    unsafe extern "system" fn find_combo_or_edit(child: HWND, lparam: LPARAM) -> BOOL {
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(child, &mut class_buf);
        if len > 0 {
            let class_name = OsString::from_wide(&class_buf[..len as usize]);
            if class_name == "ComboBox" || class_name == "Edit" || class_name == "ComboBoxEx32" {
                if let Some(text) = read_window_text_timeout(child, 100) {
                    if let Some(parsed) = parsers::parse_7z_window_title(&text) {
                        *(lparam.0 as *mut Option<(String, Option<String>)>) = Some(parsed);
                        return BOOL(0);
                    }
                }
            }
        }
        BOOL(1)
    }

    let parent = HWND(hwnd as *mut core::ffi::c_void);
    let mut result: Option<(String, Option<String>)> = None;
    unsafe {
        let _ = EnumChildWindows(
            Some(parent),
            Some(find_combo_or_edit),
            LPARAM(&mut result as *mut _ as isize),
        );
    }
    result
}

#[cfg(windows)]
struct ScopedMtaCom {
    should_uninit: bool,
}

#[cfg(windows)]
impl ScopedMtaCom {
    fn init() -> Self {
        use windows::Win32::Foundation::{S_FALSE, S_OK};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr == S_OK || hr == S_FALSE,
        }
    }
}

#[cfg(windows)]
impl Drop for ScopedMtaCom {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn get_nanazip_address_bar(hwnd: isize) -> Option<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::System::Variant::{VariantToString, VARIANT};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation8, IUIAutomation, TreeScope_Descendants, UIA_AutomationIdPropertyId,
        UIA_ValueValuePropertyId,
    };

    std::thread::spawn(move || unsafe {
        // Keep _com declared first so all COM interfaces drop before CoUninitialize.
        let _com = ScopedMtaCom::init();
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        let elem = uia
            .ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void))
            .ok()?;
        let target_id = VARIANT::from("TextBoxElement");
        let cond = uia
            .CreatePropertyCondition(UIA_AutomationIdPropertyId, &target_id)
            .ok()?;
        let item = elem.FindFirst(TreeScope_Descendants, &cond).ok()?;
        let val = item.GetCurrentPropertyValue(UIA_ValueValuePropertyId).ok()?;
        let mut buf = [0u16; 512];
        VariantToString(&val, &mut buf).ok()?;
        let tlen = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let text = String::from_utf16_lossy(&buf[..tlen]).trim().to_string();
        (!text.is_empty()).then_some(text)
    })
    .join()
    .ok()
    .flatten()
}

#[cfg(windows)]
unsafe fn tree_next_item(
    tree_hwnd: windows::Win32::Foundation::HWND,
    flag: u32,
    item: usize,
) -> usize {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Controls::TVM_GETNEXTITEM;
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG};

    let mut next: usize = 0;
    let sent = SendMessageTimeoutW(
        tree_hwnd,
        TVM_GETNEXTITEM,
        WPARAM(flag as usize),
        LPARAM(item as isize),
        SMTO_ABORTIFHUNG,
        50,
        Some(&mut next),
    );
    if sent.0 == 0 {
        0
    } else {
        next
    }
}

#[cfg(windows)]
unsafe fn find_tree_caret_index(
    tree_hwnd: windows::Win32::Foundation::HWND,
    item: usize,
    caret: usize,
    current_idx: &mut usize,
) -> Option<usize> {
    use windows::Win32::UI::Controls::{TVGN_CHILD, TVGN_NEXT};

    if item == caret {
        return Some(*current_idx);
    }
    *current_idx += 1;

    let mut child = tree_next_item(tree_hwnd, TVGN_CHILD, item);
    while child != 0 {
        if let Some(found) = find_tree_caret_index(tree_hwnd, child, caret, current_idx) {
            return Some(found);
        }
        child = tree_next_item(tree_hwnd, TVGN_NEXT, child);
    }
    None
}

#[cfg(windows)]
fn get_bandizip_tree_state(hwnd: isize) -> (Option<String>, Option<usize>) {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::Controls::{TVGN_CARET, TVGN_CHILD, TVGN_NEXT, TVGN_ROOT};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW};

    unsafe extern "system" fn find_tree(child: HWND, lparam: LPARAM) -> BOOL {
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(child, &mut class_buf);
        if len > 0 {
            let class_name = OsString::from_wide(&class_buf[..len as usize]);
            if class_name == "SysTreeView32" {
                *(lparam.0 as *mut HWND) = child;
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let parent = HWND(hwnd as *mut core::ffi::c_void);
    let mut tree_hwnd = HWND(std::ptr::null_mut());
    unsafe {
        let _ = EnumChildWindows(
            Some(parent),
            Some(find_tree),
            LPARAM(&mut tree_hwnd as *mut _ as isize),
        );
        if tree_hwnd.0.is_null() {
            return (None, None);
        }

        let root = tree_next_item(tree_hwnd, TVGN_ROOT, 0);
        let caret = tree_next_item(tree_hwnd, TVGN_CARET, 0);
        if root == 0 || caret == 0 {
            return (None, None);
        }
        if caret == root {
            return (Some(String::new()), None);
        }

        let mut child = tree_next_item(tree_hwnd, TVGN_CHILD, root);
        let mut idx = 0;
        while child != 0 {
            if let Some(found) = find_tree_caret_index(tree_hwnd, child, caret, &mut idx) {
                return (None, Some(found));
            }
            child = tree_next_item(tree_hwnd, TVGN_NEXT, child);
        }
    }

    (None, None)
}
