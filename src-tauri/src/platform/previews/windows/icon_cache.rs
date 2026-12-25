use std::{
    collections::HashMap,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use windows::{
    core::PCWSTR,
    Win32::{
        Graphics::Gdi::{CreateFontIndirectW, FONT_CHARSET, FONT_QUALITY, HFONT, LOGFONTW},
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL},
        UI::{
            Controls::IImageList,
            Shell::{
                SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON,
                SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
            },
            WindowsAndMessaging::{DestroyIcon, LoadImageW, HICON, IMAGE_ICON, LR_LOADFROMFILE},
        },
    },
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

use super::archive_tree::LARGE_ICON_SIZE;

const STACK_EXT_LIMIT: usize = 32;

pub(super) struct IconCache {
    folder: Option<Option<HICON>>,
    small: HashMap<String, Option<HICON>>,
    large: HashMap<String, Option<HICON>>,
}

impl IconCache {
    pub(super) fn new() -> Self {
        Self {
            folder: None,
            small: HashMap::new(),
            large: HashMap::new(),
        }
    }

    pub(super) fn get_or_load(&mut self, is_folder: bool, ext: &str) -> Option<HICON> {
        if is_folder {
            return self.get_or_load_folder_with(|| load_shell_icon(true, ""));
        }
        self.get_or_load_small_with(ext, |clean_ext| load_shell_icon(false, clean_ext))
    }

    pub(super) fn get_or_load_large(&mut self, ext: &str) -> Option<HICON> {
        self.get_or_load_large_with(ext, load_shell_large_icon)
    }

    fn get_or_load_folder_with<F>(&mut self, loader: F) -> Option<HICON>
    where
        F: FnOnce() -> Option<HICON>,
    {
        if let Some(cached) = self.folder {
            return cached.filter(|h| !h.is_invalid());
        }
        let loaded = loader().filter(|h| !h.is_invalid());
        self.folder = Some(loaded);
        loaded
    }

    fn get_or_load_small_with<F>(&mut self, ext: &str, loader: F) -> Option<HICON>
    where
        F: FnOnce(&str) -> Option<HICON>,
    {
        lookup_or_insert(&mut self.small, ext, loader)
    }

    fn get_or_load_large_with<F>(&mut self, ext: &str, loader: F) -> Option<HICON>
    where
        F: FnOnce(&str) -> Option<HICON>,
    {
        lookup_or_insert(&mut self.large, ext, loader)
    }
}

fn lookup_or_insert<F>(
    map: &mut HashMap<String, Option<HICON>>,
    ext: &str,
    loader: F,
) -> Option<HICON>
where
    F: FnOnce(&str) -> Option<HICON>,
{
    let mut stack_buf = [0u8; STACK_EXT_LIMIT];
    if ext.is_ascii() && ext.len() <= STACK_EXT_LIMIT {
        for (dst, &src) in stack_buf.iter_mut().zip(ext.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        // ASCII bytes remain valid UTF-8 after to_ascii_lowercase.
        let key = std::str::from_utf8(&stack_buf[..ext.len()]).unwrap_or("");
        if let Some(&cached) = map.get(key) {
            return cached.filter(|h| !h.is_invalid());
        }
        let loaded = loader(key).filter(|h| !h.is_invalid());
        map.insert(key.to_owned(), loaded);
        return loaded;
    }

    let key = ext.to_ascii_lowercase();
    if let Some(&cached) = map.get(key.as_str()) {
        return cached.filter(|h| !h.is_invalid());
    }
    let loaded = loader(&key).filter(|h| !h.is_invalid());
    map.insert(key, loaded);
    loaded
}

impl Drop for IconCache {
    fn drop(&mut self) {
        if let Some(Some(hicon)) = self.folder.take() {
            if !hicon.is_invalid() {
                unsafe {
                    let _ = DestroyIcon(hicon);
                }
            }
        }
        for (_, entry) in self.small.drain().chain(self.large.drain()) {
            if let Some(hicon) = entry {
                if !hicon.is_invalid() {
                    unsafe {
                        let _ = DestroyIcon(hicon);
                    }
                }
            }
        }
    }
}

pub(super) fn parse_icon_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split(',').next().unwrap_or("")
    };
    let clean = unquoted.trim();
    if clean.is_empty() {
        None
    } else {
        Some(PathBuf::from(clean))
    }
}

fn resolve_ico_path_for_ext(ext: &str) -> Option<PathBuf> {
    let clean = ext.trim_start_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    let progid_icon_key = format!(r"Software\Classes\QuiviT.{clean}\DefaultIcon");
    if let Ok(key) = hkcu.open_subkey(&progid_icon_key) {
        if let Ok(val) = key.get_value::<String, _>("") {
            if let Some(path) = parse_icon_path(&val) {
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }

    let ext_key = format!(r"Software\Classes\.{clean}");
    if let Ok(key) = hkcu.open_subkey(&ext_key) {
        if let Ok(progid) = key.get_value::<String, _>("") {
            let p_icon_key = format!(r"Software\Classes\{}\DefaultIcon", progid.trim());
            if let Ok(ikey) = hkcu.open_subkey(&p_icon_key) {
                if let Ok(val) = ikey.get_value::<String, _>("") {
                    if let Some(path) = parse_icon_path(&val) {
                        if path.exists() {
                            return Some(path);
                        }
                    }
                }
            }
        }
    }

    crate::platform::associations::ensure_format_icon(&clean)
}

fn load_hicon_from_ico_file(path: &Path, size: i32) -> Option<HICON> {
    if !path.exists() {
        return None;
    }
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ico"))
    {
        return None;
    }

    let wide: Vec<u16> = OsStr::new(path.as_os_str())
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let handle_res = unsafe {
        LoadImageW(
            None,
            PCWSTR(wide.as_ptr()),
            IMAGE_ICON,
            size,
            size,
            LR_LOADFROMFILE,
        )
    };

    match handle_res {
        Ok(handle) => {
            let hicon = HICON(handle.0);
            (!hicon.is_invalid()).then_some(hicon)
        }
        Err(_) => None,
    }
}

fn load_shell_large_icon(ext: &str) -> Option<HICON> {
    // Load directly from the high-resolution .ico source first to avoid
    // Shell System Image List nearest-neighbor upscaling artifacts.
    if let Some(ico_path) = resolve_ico_path_for_ext(ext) {
        if let Some(hicon) = load_hicon_from_ico_file(&ico_path, LARGE_ICON_SIZE) {
            return Some(hicon);
        }
    }

    let name = if ext.is_empty() {
        "dummy".to_string()
    } else {
        format!("dummy.{}", ext.trim_start_matches('.'))
    };
    let wide: Vec<u16> = OsStr::new(&name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut shfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
        )
    };

    if res != 0 {
        // SHIL_JUMBO (4, 256x256) then SHIL_EXTRALARGE (2, 48x48).
        for &shil in &[4, 2] {
            if let Ok(image_list) = unsafe { SHGetImageList::<IImageList>(shil) } {
                if let Ok(hicon) = unsafe { image_list.GetIcon(shfi.iIcon, 1) } {
                    if !hicon.is_invalid() {
                        return Some(hicon);
                    }
                }
            }
        }
    }

    load_shell_icon(false, ext)
}

fn load_shell_icon(is_folder: bool, ext: &str) -> Option<HICON> {
    let (query_name, attrs) = if is_folder {
        let wide: Vec<u16> = OsStr::new("dummy")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        (wide, FILE_ATTRIBUTE_DIRECTORY)
    } else {
        let name = if ext.is_empty() {
            "dummy".to_string()
        } else {
            format!("dummy.{}", ext.trim_start_matches('.'))
        };
        let wide: Vec<u16> = OsStr::new(&name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        (wide, FILE_ATTRIBUTE_NORMAL)
    };

    let mut shfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(query_name.as_ptr()),
            attrs,
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_USEFILEATTRIBUTES | SHGFI_SMALLICON,
        )
    };

    (res != 0 && !shfi.hIcon.is_invalid()).then_some(shfi.hIcon)
}

pub(super) fn create_default_ui_font(custom: Option<&LOGFONTW>) -> HFONT {
    if let Some(lf) = custom {
        let hfont = unsafe { CreateFontIndirectW(lf) };
        if !hfont.is_invalid() {
            return hfont;
        }
    }

    let font_name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    let mut lf = LOGFONTW::default();
    lf.lfHeight = -12;
    lf.lfWeight = 400;
    lf.lfCharSet = FONT_CHARSET(1);
    lf.lfQuality = FONT_QUALITY(5);
    let len = font_name.len().min(lf.lfFaceName.len());
    lf.lfFaceName[..len].copy_from_slice(&font_name[..len]);

    unsafe { CreateFontIndirectW(&lf) }
}

#[cfg(test)]
#[path = "../../../tests/previews_icon_cache_tests.rs"]
mod tests;
