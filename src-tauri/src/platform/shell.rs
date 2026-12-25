use crate::platform::gdi::{ComInitError, ScopedComInit};
use std::fs;
use std::path::Path;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, ShellExecuteW,
    FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const DELETE_RETRY_ATTEMPTS: usize = 10;
const DELETE_RETRY_DELAY: Duration = Duration::from_millis(50);

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn open_uri(uri: &str) -> Result<(), String> {
    let operation = wide_null("open");
    let target = wide_null(uri);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };

    if result.0 as isize <= 32 {
        return Err(format!("Failed to open URI: {}", uri));
    }

    Ok(())
}

fn move_to_recycle_bin_on_sta(path: &Path) -> std::io::Result<()> {
    let raw = path.to_string_lossy();
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
    };

    unsafe {
        // SHCreateItemFromParsingName rejects `\\?\` on short paths on some Windows builds,
        // while extended-length paths require the `\\?\` prefix.
        let item: IShellItem = if stripped.encode_utf16().count() < 260 {
            let wide = wide_null(&stripped);
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
        } else {
            let wide = wide_null(&raw);
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).or_else(|_| {
                let wide_stripped = wide_null(&stripped);
                SHCreateItemFromParsingName(PCWSTR(wide_stripped.as_ptr()), None)
            })
        }
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;

        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;

        op.SetOperationFlags(
            FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOFX_RECYCLEONDELETE,
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;

        op.DeleteItem(&item, None)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;

        op.PerformOperations()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;

        if op
            .GetAnyOperationsAborted()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?
            .as_bool()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "IFileOperation delete was aborted",
            ));
        }
    }

    Ok(())
}

pub fn move_to_recycle_bin(path: &Path) -> std::io::Result<()> {
    match ScopedComInit::init_sta() {
        Ok(_com) => move_to_recycle_bin_on_sta(path),
        Err(ComInitError::ChangedMode) => {
            let path = path.to_path_buf();
            let handle = std::thread::Builder::new()
                .name("shell-recycle-sta".into())
                .spawn(move || {
                    let _com = ScopedComInit::init_sta().map_err(|err| {
                        std::io::Error::new(std::io::ErrorKind::Other, err.to_string())
                    })?;
                    move_to_recycle_bin_on_sta(&path)
                })?;
            handle.join().map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::Other, "STA recycle thread panicked")
            })?
        }
        Err(err) => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            err.to_string(),
        )),
    }
}

fn clear_readonly_if_needed(path: &Path, meta: &fs::Metadata) {
    if meta.permissions().readonly() {
        let mut perms = meta.permissions();
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
}

fn retry_delete(mut op: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    for attempt in 0..DELETE_RETRY_ATTEMPTS {
        match op() {
            Ok(()) => return Ok(()),
            Err(err) if attempt + 1 == DELETE_RETRY_ATTEMPTS => return Err(err),
            Err(_) => std::thread::sleep(DELETE_RETRY_DELAY),
        }
    }
    Ok(())
}

fn remove_file_once(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                clear_readonly_if_needed(path, &meta);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub fn remove_file_robust(path: &Path) -> std::io::Result<()> {
    retry_delete(|| remove_file_once(path))
}

fn remove_dir_contents_and_self_once(dir: &Path) -> std::io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };

        if meta.file_type().is_symlink() {
            // Directory symlinks/junctions require remove_dir on Windows; file symlinks use remove_file.
            if let Err(err) = fs::remove_file(&path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    match fs::remove_dir(&path) {
                        Ok(()) => {}
                        Err(dir_err) if dir_err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(_) => return Err(err),
                    }
                }
            }
        } else if meta.is_dir() {
            remove_dir_contents_and_self_once(&path)?;
        } else {
            remove_file_once(&path)?;
        }
    }

    if let Ok(meta) = fs::symlink_metadata(dir) {
        clear_readonly_if_needed(dir, &meta);
    }

    match fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub fn remove_dir_all_robust(dir: &Path) -> std::io::Result<()> {
    retry_delete(|| remove_dir_contents_and_self_once(dir))
}
