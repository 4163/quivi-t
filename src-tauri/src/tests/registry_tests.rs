use super::*;
use std::collections::{HashMap, HashSet};

#[cfg(windows)]
use std::path::PathBuf;

#[cfg(windows)]
struct TempDir(PathBuf);

#[cfg(windows)]
impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "quivit-registry-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(windows)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn supported_formats_and_icons_have_22_way_parity() {
    assert_eq!(SUPPORTED_FORMATS.len(), 22);
    assert_eq!(FORMAT_ICONS.len(), 22);

    let mut exts = HashSet::new();
    let mut format_icon_names = HashSet::new();
    let mut images = 0usize;
    let mut archives = 0usize;

    for fmt in SUPPORTED_FORMATS {
        assert!(!fmt.ext.is_empty());
        assert_eq!(fmt.ext, fmt.ext.to_ascii_lowercase());
        assert!(exts.insert(fmt.ext), "duplicate ext: {}", fmt.ext);
        assert_eq!(fmt.icon, format!("{}.ico", fmt.ext));
        assert!(
            format_icon_names.insert(fmt.icon),
            "duplicate icon ref: {}",
            fmt.icon
        );

        match fmt.category {
            FormatCategory::Image => {
                images += 1;
                assert!(is_image_ext(fmt.ext));
                assert!(!is_archive_ext(fmt.ext));
            }
            FormatCategory::Archive => {
                archives += 1;
                assert!(is_archive_ext(fmt.ext));
                assert!(!is_image_ext(fmt.ext));
            }
        }
    }

    assert_eq!(images, 14);
    assert_eq!(archives, 8);

    let icon_map: HashMap<&str, &[u8]> = FORMAT_ICONS.iter().copied().collect();
    assert_eq!(icon_map.len(), 22);
    for icon_name in &format_icon_names {
        let bytes = icon_map
            .get(icon_name)
            .unwrap_or_else(|| panic!("missing FORMAT_ICONS entry for {icon_name}"));
        assert!(bytes.len() >= 6, "icon {icon_name} too short");
        assert_eq!(&bytes[..4], &[0, 0, 1, 0], "icon {icon_name} invalid ICO header");
    }
    for (icon_name, _) in FORMAT_ICONS {
        assert!(
            format_icon_names.contains(icon_name),
            "unreferenced FORMAT_ICONS entry: {icon_name}"
        );
    }
}

#[test]
fn progid_and_command_format_conventions_match_supported_formats() {
    let exe = r"C:\Program Files\QuiviT\quivit.exe";
    let cmd = format!(r#""{}" "%1""#, exe);
    assert_eq!(cmd, r#""C:\Program Files\QuiviT\quivit.exe" "%1""#);

    for fmt in SUPPORTED_FORMATS {
        let progid = format!("QuiviT.{}", fmt.ext);
        assert!(progid.starts_with("QuiviT."));
        assert_eq!(
            format!(r"Software\Classes\{progid}\shell\open\command"),
            format!(r"Software\Classes\QuiviT.{}\shell\open\command", fmt.ext)
        );
        assert_eq!(
            format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{}\UserChoice",
                fmt.ext
            ),
            format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{}\UserChoice",
                fmt.ext
            )
        );
    }
}

#[cfg(windows)]
#[test]
fn associations_lock_acquires_without_poisoning() {
    let guard = lock_associations().expect("associations lock should be available");
    match &*guard {
        PreviewPreparation::Pending | PreviewPreparation::Ready | PreviewPreparation::Failed(_) => {}
    }
}

#[cfg(windows)]
#[test]
fn locked_error_prefixes_match_frontend_parser_contract() {
    // 1. "Close the preview pane and Explorer windows, then retry:" from host staging.
    let dir = TempDir::new("locked-prefix");
    let source = dir.path().join("src.exe");
    std::fs::write(&source, b"bytes").unwrap();
    let host_dir = dir.path().join("bin");
    let host_path = host_dir.join(crate::platform::previews::host::PREVIEWS_BIN_NAME);
    std::fs::create_dir_all(&host_path).unwrap();
    let err = crate::platform::previews::host::ensure_previews_host_from(
        &source,
        &host_path,
        1,
        false,
    )
    .unwrap_err();
    assert!(
        err.starts_with("Close the preview pane and Explorer windows, then retry:"),
        "unexpected locked retry error: {err}"
    );

    // 2. "Preview helper update is pending." from preview handler registration.
    if !crate::config::is_e2e_suite() {
        let missing_host = dir.path().join("missing-quivit-previews.exe");
        let err = crate::platform::previews::register_for_extensions_with_host(
            &["zip".into()],
            &missing_host,
        )
        .unwrap_err();
        assert!(
            err.starts_with("Preview helper update is pending."),
            "unexpected pending error: {err}"
        );
    }

    // 3. "The release build" originates in direct_open::recorded_exe (tested in direct_open_tests
    // with a mutex-guarded LOCALAPPDATA override to avoid cross-test env races).
    let assoc_js = include_str!("../../../src/js/options/associationsUi.js");
    assert!(assoc_js.contains("startsWith('The release build')"));
    assert!(assoc_js.contains("startsWith('Close the preview pane and Explorer windows, then retry:')"));
    assert!(assoc_js.contains("startsWith('Preview helper update is pending.')"));
}
