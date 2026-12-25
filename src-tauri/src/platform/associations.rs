use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use winreg::{enums::*, RegKey};

use crate::formats::{FORMAT_ICONS, SUPPORTED_FORMATS};
use crate::models::FormatStatus;
use crate::platform::previews;

const ICON_STAMP_FILE: &str = ".icons.version";
const ICON_STAMP_VERSION: u32 = 1;

pub(crate) enum PreviewPreparation {
    Pending,
    Ready,
    Failed(String),
}

static ASSOCIATIONS_LOCK: Mutex<PreviewPreparation> = Mutex::new(PreviewPreparation::Pending);

pub(crate) fn lock_associations() -> Result<MutexGuard<'static, PreviewPreparation>, String> {
    ASSOCIATIONS_LOCK
        .lock()
        .map_err(|_| "File Types worker lock is unavailable.".to_string())
}

pub(crate) fn notify_associations_changed() {
    unsafe {
        use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

pub(crate) fn progid_for(ext: &str) -> String {
    format!("QuiviT.{ext}")
}

pub(crate) fn open_command_for(exe_str: &str) -> String {
    format!(r#""{exe_str}" "%1""#)
}

pub(crate) fn userchoice_path_for(ext: &str) -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\UserChoice")
}

fn is_extension_registered(hkcu: &RegKey, ext: &str) -> bool {
    let expected_progid = progid_for(ext);
    let command_path = format!(r"Software\Classes\{expected_progid}\shell\open\command");
    if hkcu.open_subkey(&command_path).is_err() {
        return false;
    }

    // Check UserChoice first: it is the actual default handler on Win10/11.
    if let Ok(uc_key) = hkcu.open_subkey(userchoice_path_for(ext)) {
        return uc_key
            .get_value::<String, _>("ProgId")
            .is_ok_and(|prog_id| prog_id.eq_ignore_ascii_case(&expected_progid));
    }

    // Fall back to Classes default when no UserChoice entry exists.
    let ext_key_path = format!(r"Software\Classes\.{ext}");
    hkcu.open_subkey(&ext_key_path)
        .and_then(|key| key.get_value::<String, _>(""))
        .is_ok_and(|current| current.eq_ignore_ascii_case(&expected_progid))
}

pub(crate) fn get_format_status() -> Vec<FormatStatus> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    SUPPORTED_FORMATS
        .iter()
        .map(|fmt| FormatStatus {
            ext: fmt.ext.to_string(),
            name: fmt.name.to_string(),
            icon: fmt.icon.to_string(),
            category: fmt.category.to_string(),
            registered: is_extension_registered(&hkcu, fmt.ext),
        })
        .collect()
}

pub(crate) fn registered_extensions() -> Vec<String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    SUPPORTED_FORMATS
        .iter()
        .filter(|fmt| is_extension_registered(&hkcu, fmt.ext))
        .map(|fmt| fmt.ext.to_string())
        .collect()
}

fn expected_icon_stamp() -> &'static str {
    static STAMP: OnceLock<String> = OnceLock::new();
    STAMP.get_or_init(|| {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(ICON_STAMP_VERSION.to_le_bytes());
        for (name, bytes) in FORMAT_ICONS {
            hasher.update(name.as_bytes());
            hasher.update([0]);
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2 + 12);
        use std::fmt::Write as _;
        let _ = write!(hex, "v{ICON_STAMP_VERSION}:{}:", FORMAT_ICONS.len());
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    })
}

fn icons_stamp_matches(icon_dir: &Path, stamp: &str) -> bool {
    let saved = std::fs::read_to_string(icon_dir.join(ICON_STAMP_FILE)).ok();
    if saved.as_deref().map(str::trim) != Some(stamp) {
        return false;
    }
    FORMAT_ICONS.iter().all(|(name, bytes)| {
        std::fs::metadata(icon_dir.join(name))
            .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64)
    })
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, bytes).map_err(|err| format!("Cannot prepare {}: {err}", path.display()))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Cannot prepare {}: {err}", path.display()));
    }
    Ok(())
}

pub(crate) fn provision_format_icons(roaming_dir: &Path) -> Result<(), String> {
    let icon_dir = roaming_dir.join("icons");
    std::fs::create_dir_all(&icon_dir).map_err(|err| err.to_string())?;
    let stamp = expected_icon_stamp();
    if icons_stamp_matches(&icon_dir, stamp) {
        return Ok(());
    }

    for (name, bytes) in FORMAT_ICONS {
        let path = icon_dir.join(name);
        if std::fs::read(&path).is_ok_and(|existing| existing == *bytes) {
            continue;
        }
        write_file_atomic(&path, bytes)?;
    }
    write_file_atomic(&icon_dir.join(ICON_STAMP_FILE), stamp.as_bytes())
}

fn find_format_icon_bytes(icon_file_name: &str) -> Option<&'static [u8]> {
    FORMAT_ICONS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(icon_file_name))
        .map(|(_, bytes)| *bytes)
}

fn fallback_icon_dir() -> PathBuf {
    if let Ok(localappdata) = std::env::var("LOCALAPPDATA") {
        if !localappdata.trim().is_empty() {
            return PathBuf::from(localappdata).join("QuiviT").join("icons");
        }
    }
    std::env::temp_dir().join("quivit_icons")
}

fn ensure_format_icon_in_dir(target_dir: &Path, ext: &str) -> Option<PathBuf> {
    let clean = ext.trim_start_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }
    let icon_file_name = format!("{clean}.ico");
    let bytes = find_format_icon_bytes(&icon_file_name)?;
    let target_path = target_dir.join(&icon_file_name);
    if std::fs::metadata(&target_path)
        .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64)
    {
        return Some(target_path);
    }
    std::fs::create_dir_all(target_dir).ok()?;
    write_file_atomic(&target_path, bytes).ok()?;
    Some(target_path)
}

pub(crate) fn ensure_format_icon(ext: &str) -> Option<PathBuf> {
    ensure_format_icon_in_dir(&fallback_icon_dir(), ext)
}

pub(crate) fn should_stage_on_launch(args: &[OsString], host_path: &Path) -> bool {
    if !crate::platform::direct_open::has_file_open_arg(args) || !host_path.is_file() {
        return true;
    }
    let sidecar = previews::host::read_sidecar(&previews::host::sidecar_path_for(host_path));
    if !sidecar.is_some_and(|s| s.preview_version >= previews::PREVIEW_HOST_VERSION) {
        return true;
    }
    !previews::host::proxy_path_for(host_path).is_file()
}

pub(crate) fn sync_preview_associations_impl(proxy_already_verified: bool) -> Result<bool, String> {
    if crate::config::is_e2e_suite() {
        return Ok(false);
    }

    let host = previews::resolve_previews_host_path();
    let exts = registered_extensions();
    if exts.is_empty() || !host.is_file() {
        return Ok(false);
    }

    let mut changed = if proxy_already_verified {
        previews::register_for_extensions_with_host_verified(&exts, &host)?
    } else {
        previews::register_for_extensions_with_host(&exts, &host)?
    };
    for ext in &exts {
        changed |= previews::sync_image_thumbnail_overlay(ext)?;
    }

    Ok(changed)
}

fn set_reg_string(key: &RegKey, name: &str, value: &str, context: &str) -> Result<(), String> {
    key.set_value(name, &value)
        .map_err(|err| format!("Failed writing {context}: {err}"))
}

pub(crate) fn register_associations_impl(
    roaming_dir: &Path,
    extensions: Vec<String>,
) -> Result<(), String> {
    if crate::config::is_e2e_suite() {
        return Ok(());
    }

    let exe_path = crate::platform::direct_open::release_exe()?;
    let exe_str = exe_path.to_string_lossy().into_owned();
    let icon_dir = roaming_dir.join("icons");
    for ext in &extensions {
        let icon_name = SUPPORTED_FORMATS
            .iter()
            .find(|format| format.ext.eq_ignore_ascii_case(ext))
            .map(|format| format.icon)
            .unwrap_or("jpg.ico");
        if !icon_dir.join(icon_name).is_file() {
            return Err(
                "File Types icons are unavailable. Restart QuiviT, then save again.".into(),
            );
        }
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let host = previews::resolve_previews_host_path();
    previews::register_for_extensions_with_host(&extensions, &host)?;
    let cmd_val = open_command_for(&exe_str);

    for ext in &extensions {
        let lower_ext = ext.to_lowercase();
        let format_info = SUPPORTED_FORMATS.iter().find(|f| f.ext == lower_ext);
        let display_name = format_info.map(|f| f.name).unwrap_or("QuiviT File");
        let icon_name = format_info.map(|f| f.icon).unwrap_or("jpg.ico");
        let progid = progid_for(&lower_ext);

        let ext_key_path = format!(r"Software\Classes\.{lower_ext}");
        let (ext_key, _) = hkcu
            .create_subkey(&ext_key_path)
            .map_err(|e| format!("Failed creating subkey {ext_key_path}: {e}"))?;
        set_reg_string(&ext_key, "", &progid, &ext_key_path)?;

        let owp_path = format!(r"Software\Classes\.{lower_ext}\OpenWithProgids");
        if let Ok((owp_key, _)) = hkcu.create_subkey(&owp_path) {
            let _ = owp_key.set_value(&progid, &"");
        }

        let progid_path = format!(r"Software\Classes\{progid}");
        let (progid_key, _) = hkcu
            .create_subkey(&progid_path)
            .map_err(|e| format!("Failed creating progid {progid_path}: {e}"))?;
        set_reg_string(&progid_key, "", display_name, &progid_path)?;
        previews::sync_image_thumbnail_overlay(&lower_ext)?;

        let icon_path_key = format!(r"Software\Classes\{progid}\DefaultIcon");
        let (icon_key, _) = hkcu
            .create_subkey(&icon_path_key)
            .map_err(|e| format!("Failed creating DefaultIcon {icon_path_key}: {e}"))?;
        let full_icon_path = icon_dir.join(icon_name).to_string_lossy().into_owned();
        set_reg_string(&icon_key, "", &full_icon_path, &icon_path_key)?;

        let cmd_path = format!(r"Software\Classes\{progid}\shell\open\command");
        let (cmd_key, _) = hkcu
            .create_subkey(&cmd_path)
            .map_err(|e| format!("Failed creating command {cmd_path}: {e}"))?;
        set_reg_string(&cmd_key, "", &cmd_val, &cmd_path)?;
    }

    let (cap_key, _) = hkcu
        .create_subkey(r"Software\QuiviT\Capabilities")
        .map_err(|e| format!("Failed creating Capabilities key: {e}"))?;
    set_reg_string(&cap_key, "ApplicationName", "QuiviT", "Capabilities\\ApplicationName")?;
    set_reg_string(
        &cap_key,
        "ApplicationDescription",
        "QuiviT Image Viewer",
        "Capabilities\\ApplicationDescription",
    )?;

    let (fa_key, _) = hkcu
        .create_subkey(r"Software\QuiviT\Capabilities\FileAssociations")
        .map_err(|e| format!("Failed creating FileAssociations key: {e}"))?;
    for ext in &extensions {
        let lower_ext = ext.to_lowercase();
        let progid = progid_for(&lower_ext);
        let name = format!(".{lower_ext}");
        set_reg_string(&fa_key, &name, &progid, &format!("FileAssociations\\{name}"))?;
    }

    let (reg_apps, _) = hkcu
        .create_subkey(r"Software\RegisteredApplications")
        .map_err(|e| format!("Failed creating RegisteredApplications: {e}"))?;
    set_reg_string(
        &reg_apps,
        "QuiviT",
        r"Software\QuiviT\Capabilities",
        "RegisteredApplications\\QuiviT",
    )?;

    let (app_key, _) = hkcu
        .create_subkey(r"Software\Classes\Applications\quivit.exe")
        .map_err(|e| format!("Failed creating quivit.exe key: {e}"))?;
    let (app_cmd, _) = app_key
        .create_subkey(r"shell\open\command")
        .map_err(|e| format!("Failed creating app command key: {e}"))?;
    set_reg_string(&app_cmd, "", &cmd_val, r"quivit.exe\shell\open\command")?;

    let (app_supported, _) = app_key
        .create_subkey("SupportedTypes")
        .map_err(|e| format!("Failed creating SupportedTypes key: {e}"))?;
    for ext in &extensions {
        let lower_ext = ext.to_lowercase();
        let name = format!(".{lower_ext}");
        set_reg_string(&app_supported, &name, "", &format!("SupportedTypes\\{name}"))?;
    }

    Ok(())
}

pub(crate) fn unregister_associations_impl(extensions: Vec<String>) -> Result<(), String> {
    if crate::config::is_e2e_suite() {
        return Ok(());
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    previews::unregister_for_extensions(&extensions)?;

    for ext in &extensions {
        let lower_ext = ext.to_lowercase();
        let progid = progid_for(&lower_ext);

        let progid_path = format!(r"Software\Classes\{progid}");
        if previews::has_foreign_progid_handlers(&lower_ext) {
            // Keep the external shell relay while removing QuiviT's open command.
            let _ = hkcu.delete_subkey_all(format!(r"{progid_path}\shell\open"));
            let _ = hkcu.delete_subkey_all(format!(r"{progid_path}\DefaultIcon"));
        } else {
            let _ = hkcu.delete_subkey_all(&progid_path);
        }

        let ext_key_path = format!(r"Software\Classes\.{lower_ext}");
        if let Ok(ext_key) = hkcu.open_subkey_with_flags(&ext_key_path, KEY_ALL_ACCESS) {
            if ext_key
                .get_value::<String, _>("")
                .is_ok_and(|default_val| default_val.eq_ignore_ascii_case(&progid))
            {
                let _ = ext_key.delete_value("");
            }
        }

        let owp_path = format!(r"Software\Classes\.{lower_ext}\OpenWithProgids");
        if let Ok(owp_key) = hkcu.open_subkey_with_flags(&owp_path, KEY_ALL_ACCESS) {
            let _ = owp_key.delete_value(&progid);
        }

        if let Ok(fa_key) = hkcu.open_subkey_with_flags(
            r"Software\QuiviT\Capabilities\FileAssociations",
            KEY_ALL_ACCESS,
        ) {
            let _ = fa_key.delete_value(format!(".{lower_ext}"));
        }

        if let Ok(app_supported) = hkcu.open_subkey_with_flags(
            r"Software\Classes\Applications\quivit.exe\SupportedTypes",
            KEY_ALL_ACCESS,
        ) {
            let _ = app_supported.delete_value(format!(".{lower_ext}"));
        }
    }

    let has_remaining = hkcu
        .open_subkey(r"Software\QuiviT\Capabilities\FileAssociations")
        .is_ok_and(|fa_key| fa_key.enum_values().count() > 0);
    if !has_remaining {
        let _ = hkcu.delete_subkey_all(r"Software\QuiviT");
        if let Ok(reg_apps) =
            hkcu.open_subkey_with_flags(r"Software\RegisteredApplications", KEY_ALL_ACCESS)
        {
            let _ = reg_apps.delete_value("QuiviT");
        }
    }

    if hkcu
        .open_subkey(r"Software\Classes\Applications\quivit.exe\SupportedTypes")
        .is_ok_and(|app_supported| app_supported.enum_values().count() == 0)
    {
        let _ = hkcu.delete_subkey_all(r"Software\Classes\Applications\quivit.exe");
    }

    Ok(())
}

#[cfg(test)]
#[path = "../tests/registry_tests.rs"]
mod tests;
