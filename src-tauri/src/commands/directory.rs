use std::fs::{self, OpenOptions};
use std::path::{Component, Path};

use crate::formats::{is_archive_ext, is_image_ext};
use crate::models::{DirectoryMetadataResult, DirectoryReadResult, FileEntry, LibraryProviderEntry};
use crate::platform::attributes::is_hidden_path;

pub fn read_directory_impl(
    path: &str,
    show_hidden: bool,
    target_name_override: Option<&str>,
) -> Result<DirectoryReadResult, String> {
    let input_path = Path::new(path);
    let input_meta = fs::metadata(input_path).map_err(|_| "Path does not exist".to_string())?;
    let input_is_file = input_meta.is_file();

    let dir = if input_is_file {
        input_path.parent().unwrap_or(Path::new(""))
    } else {
        input_path
    };

    let target_filename = if let Some(name) = target_name_override {
        name
    } else if input_is_file {
        input_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
    } else {
        ""
    };

    let has_gallery_sidecar = dir.join("gallery.json").is_file();
    let is_library_or_gallery = has_gallery_sidecar || crate::library::is_within_library(dir);

    let mut files = Vec::new();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let is_dir = file_type.is_dir();
            let is_file = file_type.is_file();
            if !is_dir && !is_file {
                continue;
            }

            let os_name = entry.file_name();
            let ext_upper = if is_dir {
                String::new()
            } else {
                let Some(ext) = Path::new(&os_name).extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if !(is_image_ext(ext)
                    || is_archive_ext(ext)
                    || (is_library_or_gallery && ext.eq_ignore_ascii_case("mp4")))
                {
                    continue;
                }
                ext.to_uppercase()
            };

            let name = os_name.to_str().unwrap_or("").to_string();
            let metadata_res = entry.metadata();
            let is_hidden = is_hidden_path(&name, metadata_res.as_ref().ok());

            if !show_hidden && is_hidden && name != target_filename {
                continue;
            }

            let date = metadata_res
                .as_ref()
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis().to_string())
                .unwrap_or_default();

            let path_str = entry.path().to_string_lossy().into_owned();

            if is_dir {
                files.push(FileEntry::new_directory(name, path_str, date, is_hidden));
            } else {
                let size = metadata_res.as_ref().map(|m| m.len()).unwrap_or(0);
                files.push(FileEntry::new_file(
                    name, path_str, ext_upper, date, is_hidden, size,
                ));
            }
        }
    }

    files.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natord::compare(&a.name, &b.name))
    });

    let initial_index = files
        .iter()
        .position(|f| f.name == target_filename)
        .unwrap_or(0);

    let parent_dir_str = if let Some(parent) = dir.parent() {
        if parent.as_os_str().is_empty() {
            Some("__DRIVES__".to_string())
        } else {
            Some(parent.to_string_lossy().into_owned())
        }
    } else {
        Some("__DRIVES__".to_string())
    };

    Ok(DirectoryReadResult {
        files,
        initial_index,
        target_filename: target_filename.to_string(),
        directory: dir.to_string_lossy().into_owned(),
        parent_directory: parent_dir_str,
        has_gallery_sidecar,
    })
}

#[tauri::command(async)]
pub fn read_directory(
    path: String,
    show_hidden: Option<bool>,
    target_name: Option<String>,
) -> Result<DirectoryReadResult, String> {
    read_directory_impl(&path, show_hidden.unwrap_or(false), target_name.as_deref())
}

#[tauri::command(async)]
pub fn get_drives() -> Vec<String> {
    #[cfg(windows)]
    {
        let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        let mut drives = Vec::new();
        for bit in 0..26u32 {
            if mask & (1 << bit) != 0 {
                let letter = (b'A' + bit as u8) as char;
                drives.push(format!("{letter}:\\"));
            }
        }
        drives
    }
    #[cfg(not(windows))]
    {
        let mut drives = Vec::new();
        for c in b'A'..=b'Z' {
            let path = format!("{}:\\", c as char);
            if Path::new(&path).exists() {
                drives.push(path);
            }
        }
        drives
    }
}

#[tauri::command(async)]
pub fn get_path_kind(path: String) -> String {
    match fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => "directory".to_string(),
        Ok(meta) if meta.is_file() => "file".to_string(),
        _ => "missing".to_string(),
    }
}

#[tauri::command(async)]
pub fn get_file_sizes(paths: Vec<String>) -> std::collections::HashMap<String, u64> {
    paths
        .into_iter()
        .filter_map(|path| {
            let metadata = fs::metadata(&path).ok()?;
            metadata.is_file().then(|| (path, metadata.len()))
        })
        .collect()
}

#[tauri::command(async)]
pub fn read_text_file(path: String) -> Result<String, String> {
    fs::read_to_string(&path).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn write_text_file(path: String, content: String) -> Result<(), String> {
    let p = Path::new(&path);
    crate::library::ensure_library_write_allowed(p)?;
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&path, content).map_err(|e| e.to_string())
}

fn is_safe_placeholder_filename(filename: &str) -> bool {
    if filename.is_empty() || filename.contains('/') || filename.contains('\\') {
        return false;
    }
    let mut components = Path::new(filename).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

#[tauri::command(async)]
pub fn create_placeholder_files(dir: String, filenames: Vec<String>) -> Result<(), String> {
    let dir_path = Path::new(&dir);
    crate::library::ensure_library_write_allowed(dir_path)?;
    for filename in &filenames {
        if !is_safe_placeholder_filename(filename) {
            return Err(format!("Invalid placeholder filename: {filename}"));
        }
    }
    fs::create_dir_all(dir_path).map_err(|e| e.to_string())?;
    for filename in filenames {
        let file_path = dir_path.join(filename);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file_path)
        {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

#[tauri::command(async)]
pub fn remove_file(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    crate::library::ensure_library_write_allowed(p)?;
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command(async)]
pub fn read_library_tree() -> Result<Vec<LibraryProviderEntry>, String> {
    crate::library::read_library_tree()
}

#[tauri::command(async)]
pub async fn remove_directory(path: String) -> Result<(), String> {
    // Recycle plus the retry-sleep fallback below block the calling thread,
    // so run them on the blocking pool like move_library instead of holding
    // a Tauri async worker for the whole operation.
    tauri::async_runtime::spawn_blocking(move || remove_directory_impl(path))
        .await
        .map_err(|err| format!("Library removal worker failed: {err}"))?
}

fn remove_directory_impl(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    crate::library::ensure_library_write_allowed(p)?;
    if !p.exists() {
        return Ok(());
    }

    let lib_dir = crate::config::configured_library_dir()?;

    let canonical_lib = fs::canonicalize(&lib_dir)
        .map_err(|e| format!("Failed to canonicalize library root: {e}"))?;
    let canonical_target =
        fs::canonicalize(p).map_err(|e| format!("Failed to canonicalize target path: {e}"))?;

    if !canonical_target.starts_with(&canonical_lib) || canonical_target == canonical_lib {
        return Err("Cannot remove path outside of library root".into());
    }

    #[cfg(windows)]
    let recycled = crate::platform::shell::move_to_recycle_bin(&canonical_target).is_ok();
    #[cfg(not(windows))]
    let recycled = false;

    if !recycled && canonical_target.exists() {
        #[cfg(windows)]
        {
            if canonical_target.is_dir() {
                crate::platform::shell::remove_dir_all_robust(&canonical_target)
                    .map_err(|e| e.to_string())?;
            } else {
                crate::platform::shell::remove_file_robust(&canonical_target)
                    .map_err(|e| e.to_string())?;
            }
        }
        #[cfg(not(windows))]
        {
            if canonical_target.is_dir() {
                fs::remove_dir_all(&canonical_target).map_err(|e| e.to_string())?;
            } else {
                fs::remove_file(&canonical_target).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

const METADATA_FILENAMES: [&str; 6] = [
    "comicinfo.xml",
    "comicinfo.json",
    "meta.json",
    "comet.xml",
    "comet.json",
    "metadata.opf",
];

#[tauri::command(async)]
pub fn find_directory_metadata(dir_path: String) -> Result<Option<DirectoryMetadataResult>, String> {
    let input_path = Path::new(&dir_path);
    let Ok(input_meta) = fs::metadata(input_path) else {
        return Ok(None);
    };

    let dir = if input_meta.is_file() {
        input_path.parent().unwrap_or(Path::new(""))
    } else {
        input_path
    };

    if !crate::library::is_within_library(dir) {
        return Ok(None);
    }

    #[cfg(windows)]
    {
        for target in &METADATA_FILENAMES {
            let meta_path = dir.join(target);
            if let Ok(content) = fs::read_to_string(&meta_path) {
                return Ok(Some(DirectoryMetadataResult {
                    meta_path: meta_path.to_string_lossy().into_owned(),
                    content,
                    dir_path: dir.to_string_lossy().into_owned(),
                }));
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Ok(entries) = fs::read_dir(dir) {
            let mut best: Option<(usize, std::path::PathBuf)> = None;
            for entry in entries.flatten() {
                let os_name = entry.file_name();
                let Some(name) = os_name.to_str() else {
                    continue;
                };
                let Some(rank) = METADATA_FILENAMES
                    .iter()
                    .position(|target| name.eq_ignore_ascii_case(target))
                else {
                    continue;
                };
                if best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
                    best = Some((rank, entry.path()));
                    if rank == 0 {
                        break;
                    }
                }
            }
            if let Some((_, meta_path)) = best {
                if let Ok(content) = fs::read_to_string(&meta_path) {
                    return Ok(Some(DirectoryMetadataResult {
                        meta_path: meta_path.to_string_lossy().into_owned(),
                        content,
                        dir_path: dir.to_string_lossy().into_owned(),
                    }));
                }
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
#[path = "../tests/directory_tests.rs"]
mod directory_tests;
