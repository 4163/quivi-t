use super::*;
use crate::platform::previews::windows::media_loader::{
    load_media, supports_image_extension, MediaKind, Payload, MAX_MEDIA_BYTES,
};
use crate::platform::previews::windows::theme::{css_color, foreground, foreground_colorref, rgba};
use std::{
    fs::{self, File},
    path::Path,
    sync::atomic::AtomicBool,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "quivit-image-pane-test-{name}-{}-{}",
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

#[test]
fn media_kind_for_path_and_ext_maps_supported_extensions() {
    assert_eq!(
        MediaKind::for_path(Path::new("a.webp")),
        Some(MediaKind::Raster("image/webp"))
    );
    assert_eq!(
        MediaKind::for_path(Path::new("a.WEBP")),
        Some(MediaKind::Raster("image/webp"))
    );
    assert_eq!(
        MediaKind::for_path(Path::new("a.apng")),
        Some(MediaKind::Raster("image/png"))
    );
    assert_eq!(
        MediaKind::for_path(Path::new("a.avif")),
        Some(MediaKind::Raster("image/avif"))
    );
    assert_eq!(
        MediaKind::for_path(Path::new("a.gif")),
        Some(MediaKind::Raster("image/gif"))
    );
    assert_eq!(MediaKind::for_path(Path::new("a.svg")), Some(MediaKind::Svg));
    assert_eq!(MediaKind::for_path(Path::new("a.ico")), Some(MediaKind::Ico));

    for ext in ["webp", "WEBP", "apng", "avif", "gif", "svg", "ico"] {
        assert!(supports_image_extension(ext), "expected supported for {ext}");
    }

    for unsupported in ["a.png", "a.jpg", "a.cbz", "a.txt", "no_ext"] {
        assert!(
            MediaKind::for_path(Path::new(unsupported)).is_none(),
            "expected None for {unsupported}"
        );
    }
    for unsupported in ["png", "jpg", "cbz", "txt", ""] {
        assert!(
            !supports_image_extension(unsupported),
            "expected unsupported for {unsupported}"
        );
    }
}

#[test]
fn load_media_handles_raster_animation_hint_svg_and_ico() {
    let dir = TempDir::new("valid");
    let cancelled = AtomicBool::new(false);

    // Static WebP (no VP8X animation flag) sets animated = false.
    let webp = dir.path().join("sample.webp");
    fs::write(&webp, b"RIFFtestWEBP").unwrap();
    match load_media(&webp, MediaKind::Raster("image/webp"), &cancelled).unwrap() {
        Payload::Media {
            bytes,
            mime,
            animated,
        } => {
            assert_eq!(bytes.as_ref(), b"RIFFtestWEBP");
            assert_eq!(mime, "image/webp");
            assert!(!animated);
        }
        Payload::Ico(_) => panic!("expected Media payload"),
    }

    // Animated WebP (VP8X with bit 1 animation flag set) sets animated = true.
    let anim_webp = dir.path().join("anim.webp");
    let mut anim_bytes = Vec::new();
    anim_bytes.extend_from_slice(b"RIFF");
    anim_bytes.extend_from_slice(&20u32.to_le_bytes());
    anim_bytes.extend_from_slice(b"WEBP");
    anim_bytes.extend_from_slice(b"VP8X");
    anim_bytes.extend_from_slice(&10u32.to_le_bytes());
    anim_bytes.push(0b0000_0010);
    anim_bytes.extend_from_slice(&[0u8; 9]);
    fs::write(&anim_webp, &anim_bytes).unwrap();
    match load_media(&anim_webp, MediaKind::Raster("image/webp"), &cancelled).unwrap() {
        Payload::Media { mime, animated, .. } => {
            assert_eq!(mime, "image/webp");
            assert!(animated);
        }
        Payload::Ico(_) => panic!("expected Media payload"),
    }

    // SVG always reports image/svg+xml and animated = false (handled by SVG path).
    let svg = dir.path().join("sample.svg");
    fs::write(&svg, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    match load_media(&svg, MediaKind::Svg, &cancelled).unwrap() {
        Payload::Media {
            bytes,
            mime,
            animated,
        } => {
            assert_eq!(bytes.as_ref(), b"<svg xmlns='http://www.w3.org/2000/svg'/>");
            assert_eq!(mime, "image/svg+xml");
            assert!(!animated);
        }
        Payload::Ico(_) => panic!("expected Media payload"),
    }

    let (_, ico_bytes) = crate::formats::FORMAT_ICONS
        .iter()
        .find(|(name, _)| *name == "ico.ico")
        .expect("bundled ico.ico asset missing");
    let ico = dir.path().join("sample.ico");
    fs::write(&ico, ico_bytes).unwrap();
    match load_media(&ico, MediaKind::Ico, &cancelled).unwrap() {
        Payload::Ico(image) => {
            assert!(image.width() > 0 && image.height() > 0);
        }
        Payload::Media { .. } => panic!("expected Ico payload"),
    }
}

#[test]
fn load_media_handles_errors_cancellation_and_size_limit() {
    let dir = TempDir::new("errors");
    let cancelled = AtomicBool::new(false);

    let missing = dir.path().join("missing.webp");
    assert!(load_media(&missing, MediaKind::Raster("image/webp"), &cancelled).is_err());

    let small = dir.path().join("small.svg");
    fs::write(&small, b"<svg/>").unwrap();
    let cancelled_flag = AtomicBool::new(true);
    let err = match load_media(&small, MediaKind::Svg, &cancelled_flag) {
        Ok(_) => panic!("expected cancellation error"),
        Err(err) => err,
    };
    assert_eq!(err, "Preview cancelled.");

    let bad_ico = dir.path().join("bad.ico");
    fs::write(&bad_ico, b"not-an-ico").unwrap();
    assert!(load_media(&bad_ico, MediaKind::Ico, &cancelled).is_err());

    let oversized = dir.path().join("huge.avif");
    let file = File::create(&oversized).unwrap();
    file.set_len(MAX_MEDIA_BYTES + 1).unwrap();
    drop(file);
    let err = match load_media(&oversized, MediaKind::Raster("image/avif"), &cancelled) {
        Ok(_) => panic!("expected size limit error"),
        Err(err) => err,
    };
    assert_eq!(err, "Image exceeds the preview size limit.");
}

#[test]
fn color_and_foreground_helpers_match_unified_luminance_boundary() {
    assert_eq!(css_color(COLORREF(0x00_33_22_11)), "#112233");
    assert_eq!(css_color(COLORREF(0x00_00_00_00)), "#000000");
    assert_eq!(css_color(COLORREF(0x00_ff_ff_ff)), "#ffffff");

    assert_eq!(rgba(COLORREF(0x00_33_22_11)), (0x11, 0x22, 0x33, 255));
    assert_eq!(rgba(COLORREF(0x00_ff_80_00)), (0x00, 0x80, 0xff, 255));

    assert_eq!(foreground(COLORREF(0x00_00_00_00)), "#eeeeee");
    assert_eq!(foreground(COLORREF(0x00_ff_ff_ff)), "#202020");
    // Unified boundary: sum < 384 is dark, sum == 384 (128+128+128) is light.
    assert_eq!(foreground(COLORREF(0x00_80_80_7f)), "#eeeeee");
    assert_eq!(foreground(COLORREF(0x00_80_80_80)), "#202020");
    assert_eq!(foreground_colorref(COLORREF(0x00_80_80_7f)), COLORREF(0x00_ee_ee_ee));
    assert_eq!(foreground_colorref(COLORREF(0x00_80_80_80)), COLORREF(0x00_20_20_20));
}

#[test]
fn protocol_csp_navigation_and_reload_helpers_preserve_security_contracts() {
    assert_eq!(csp_for_request("/media", Some("image/svg+xml")), SVG_CSP);
    assert_eq!(csp_for_request("/media", Some("image/webp")), CSP);
    assert_eq!(csp_for_request("/media", None), CSP);
    assert_eq!(csp_for_request("/", Some("image/svg+xml")), CSP);

    assert!(is_allowed_navigation_url("https://quivit-preview.localhost/"));
    assert!(is_allowed_navigation_url(
        "https://quivit-preview.localhost/?v=2&animated=0&kind=raster"
    ));
    assert!(is_allowed_navigation_url("quivit-preview://localhost/"));
    assert!(is_allowed_navigation_url(
        "quivit-preview://localhost/?v=3&animated=1&kind=svg"
    ));
    assert!(!is_allowed_navigation_url("https://quivit-preview.localhost/media"));
    assert!(!is_allowed_navigation_url("https://example.com/"));

    assert_eq!(
        media_query(4, false, "image/webp"),
        "?v=4&animated=0&kind=raster"
    );
    assert_eq!(
        media_query(5, true, "image/gif"),
        "?v=5&animated=1&kind=raster"
    );
    assert_eq!(
        media_query(6, false, "image/svg+xml"),
        "?v=6&animated=0&kind=svg"
    );

    let script = reload_script(7, true, "image/webp");
    assert!(script.contains("window.__quivitPreviewLoad(7,true,'raster')"));
    assert!(script.contains("location.replace('/?v=7&animated=1&kind=raster')"));

    let bounds = webview_bounds(
        RECT {
            left: 10,
            top: 20,
            right: 210,
            bottom: 120,
        },
        1,
    );
    let size = bounds.size.to_physical::<u32>(1.0);
    assert_eq!((size.width, size.height), (200, 100));

    let clamped = webview_bounds(RECT::default(), 1);
    let clamped_size = clamped.size.to_physical::<u32>(1.0);
    assert_eq!((clamped_size.width, clamped_size.height), (1, 1));
}
