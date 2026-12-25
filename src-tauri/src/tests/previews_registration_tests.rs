use super::*;
use std::fs;
use std::path::PathBuf;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "quivit-previews-reg-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn format_guid_braced(guid: GUID) -> String {
    format!("{{{guid:?}}}")
}

#[test]
fn supports_extension_matches_archives_and_previewed_images() {
    for ext in ["zip", "cbz", "rar", "cbr", "7z", "cb7", "cbt", "tar"] {
        assert!(supports_extension(ext), "expected archive {ext} supported");
    }
    for ext in ["webp", "apng", "avif", "gif", "svg", "ico"] {
        assert!(supports_extension(ext), "expected image {ext} supported");
    }
    for ext in ["jpg", "jpeg", "jfif", "png", "bmp", "dib", "tif", "tiff", "txt", "mp4", ""] {
        assert!(!supports_extension(ext), "expected {ext} unsupported");
    }

    let supported_count = crate::formats::SUPPORTED_FORMATS
        .iter()
        .filter(|fmt| supports_extension(fmt.ext))
        .count();
    assert_eq!(supported_count, 14);
}

#[test]
fn has_thumbnail_matches_only_native_thumbnail_formats() {
    for ext in ["webp", "apng", "avif", "svg"] {
        assert!(has_thumbnail(ext), "expected thumbnail support for {ext}");
    }
    for ext in ["gif", "ico", "jpg", "png", "zip", "cbz", "rar", "7z", "tar", ""] {
        assert!(!has_thumbnail(ext), "expected no thumbnail support for {ext}");
    }

    let thumbnail_count = crate::formats::SUPPORTED_FORMATS
        .iter()
        .filter(|fmt| has_thumbnail(fmt.ext))
        .count();
    assert_eq!(thumbnail_count, 4);
}

#[test]
fn is_quivit_class_is_case_insensitive_and_rejects_foreign_clsids() {
    for clsid in [
        PREVIEW_HANDLER_CLSID_TEXT,
        IMAGE_PREVIEW_CLSID_TEXT,
        IMAGE_THUMBNAIL_CLSID_TEXT,
    ] {
        assert!(is_quivit_class(clsid));
        assert!(is_quivit_class(&clsid.to_ascii_lowercase()));
    }
    assert!(!is_quivit_class(""));
    assert!(!is_quivit_class("{00000000-0000-0000-0000-000000000000}"));
    assert!(!is_quivit_class(PREVIEW_HANDLER_CATEGORY));
    assert!(!is_quivit_class(THUMBNAIL_CATEGORY));
}

#[test]
fn clsid_and_category_constants_are_consistent_and_distinct() {
    assert_eq!(
        format_guid_braced(PREVIEW_HANDLER_CLSID).to_ascii_uppercase(),
        PREVIEW_HANDLER_CLSID_TEXT
    );
    assert_eq!(
        format_guid_braced(IMAGE_THUMBNAIL_CLSID).to_ascii_uppercase(),
        IMAGE_THUMBNAIL_CLSID_TEXT
    );
    assert_eq!(
        format_guid_braced(GUID::from_u128(
            super::super::super::contract::IMAGE_PREVIEW_CLSID
        ))
        .to_ascii_uppercase(),
        IMAGE_PREVIEW_CLSID_TEXT
    );
    assert_ne!(PREVIEW_HANDLER_CLSID_TEXT, IMAGE_PREVIEW_CLSID_TEXT);
    assert_ne!(PREVIEW_HANDLER_CLSID_TEXT, IMAGE_THUMBNAIL_CLSID_TEXT);
    assert_ne!(IMAGE_PREVIEW_CLSID_TEXT, IMAGE_THUMBNAIL_CLSID_TEXT);
    assert_ne!(PREVIEW_HANDLER_CATEGORY, THUMBNAIL_CATEGORY);
    assert_eq!(IMAGE_PREVIEW_MIN_HOST_VERSION, 3);
    assert_eq!(GIF_PREVIEW_MIN_HOST_VERSION, 5);
}

#[test]
fn svg_shell_handlers_and_shell_path_helpers() {
    let mut handlers = SvgShellHandlers::default();
    assert!(!handlers.is_external());

    let ext = ExternalHandler {
        clsid: "{11111111-1111-1111-1111-111111111111}".into(),
        source: r".svg\shellex\test".into(),
    };
    handlers.preview = Some(ext.clone());
    assert!(handlers.is_external());

    handlers.preview = None;
    handlers.thumbnail = Some(ext);
    assert!(handlers.is_external());

    assert_eq!(
        shell_path("cbz", PREVIEW_HANDLER_CATEGORY),
        format!(r"Software\Classes\QuiviT.cbz\shellex\{PREVIEW_HANDLER_CATEGORY}")
    );
    assert_eq!(
        shell_path("webp", THUMBNAIL_CATEGORY),
        format!(r"Software\Classes\QuiviT.webp\shellex\{THUMBNAIL_CATEGORY}")
    );
}

#[test]
fn register_for_extensions_returns_pending_prefix_without_registry_writes() {
    if crate::config::is_e2e_suite() {
        return;
    }

    let dir = TempDir::new("pending");
    let missing_host = dir.path().join("quivit-previews.exe");

    // Unsupported extensions are filtered out without touching host or registry.
    assert_eq!(
        register_for_extensions_with_host(&["jpg".into(), "png".into()], &missing_host),
        Ok(false)
    );

    // Missing host returns locked pending prefix before any registry call.
    let err = register_for_extensions_with_host(&["zip".into()], &missing_host).unwrap_err();
    assert!(
        err.starts_with("Preview helper update is pending."),
        "unexpected error: {err}"
    );

    // Present host with stale sidecar version returns pending prefix for images and gif.
    fs::write(&missing_host, b"stub-host").unwrap();
    let sidecar_path = super::super::super::host::sidecar_path_for(&missing_host);
    let sidecar = super::super::super::host::PreviewsSidecar {
        preview_version: 2,
        profile: "release".into(),
        sha256: "deadbeef".into(),
        app_path: None,
        proxy_sha256: None,
    };
    fs::write(&sidecar_path, serde_json::to_string(&sidecar).unwrap()).unwrap();
    let err = register_for_extensions_with_host(&["webp".into()], &missing_host).unwrap_err();
    assert!(
        err.starts_with("Preview helper update is pending."),
        "unexpected error: {err}"
    );

    let gif_sidecar = super::super::super::host::PreviewsSidecar {
        preview_version: GIF_PREVIEW_MIN_HOST_VERSION - 1,
        ..sidecar
    };
    fs::write(&sidecar_path, serde_json::to_string(&gif_sidecar).unwrap()).unwrap();
    let err = register_for_extensions_with_host(&["gif".into()], &missing_host).unwrap_err();
    assert!(
        err.starts_with("Preview helper update is pending."),
        "unexpected error: {err}"
    );
}

#[test]
fn clsid_for_ext_and_shared_image_extension_helper_match() {
    for fmt in crate::formats::SUPPORTED_FORMATS {
        let is_image_preview = super::super::media_loader::supports_image_extension(fmt.ext);
        assert_eq!(
            supports_extension(fmt.ext),
            crate::formats::is_archive_ext(fmt.ext) || is_image_preview,
            "mismatch for {}",
            fmt.ext
        );
        if crate::formats::is_archive_ext(fmt.ext) {
            assert_eq!(clsid_for_ext(fmt.ext), PREVIEW_HANDLER_CLSID_TEXT);
        } else {
            assert_eq!(clsid_for_ext(fmt.ext), IMAGE_PREVIEW_CLSID_TEXT);
        }
    }
}

#[test]
fn image_host_ready_skips_proxy_hash_when_not_needed_or_verified() {
    let dir = TempDir::new("host-ready");
    let host = dir.path().join("quivit-previews.exe");
    let sidecar = super::super::super::host::PreviewsSidecar {
        preview_version: IMAGE_PREVIEW_MIN_HOST_VERSION,
        profile: "release".into(),
        sha256: "abc".into(),
        app_path: None,
        proxy_sha256: Some("wrong-hash".into()),
    };

    assert!(!image_host_ready(&host, None, false, false, false));
    assert!(image_host_ready(&host, Some(&sidecar), false, false, false));
    assert!(!image_host_ready(&host, Some(&sidecar), false, true, false));
    assert!(image_host_ready(&host, Some(&sidecar), false, true, true));
    assert!(!image_host_ready(&host, Some(&sidecar), true, false, true));

    let gif_sidecar = super::super::super::host::PreviewsSidecar {
        preview_version: GIF_PREVIEW_MIN_HOST_VERSION,
        ..sidecar
    };
    assert!(image_host_ready(&host, Some(&gif_sidecar), true, false, false));
    assert!(!image_host_ready(&host, Some(&gif_sidecar), true, true, false));
    assert!(image_host_ready(&host, Some(&gif_sidecar), true, true, true));
}
