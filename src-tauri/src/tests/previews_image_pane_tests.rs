use super::*;
use std::fs;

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
fn media_kind_for_path_maps_supported_extensions() {
    assert!(matches!(
        MediaKind::for_path(Path::new("a.webp")),
        Some(MediaKind::Raster("image/webp"))
    ));
    assert!(matches!(
        MediaKind::for_path(Path::new("a.WEBP")),
        Some(MediaKind::Raster("image/webp"))
    ));
    assert!(matches!(
        MediaKind::for_path(Path::new("a.apng")),
        Some(MediaKind::Raster("image/png"))
    ));
    assert!(matches!(
        MediaKind::for_path(Path::new("a.avif")),
        Some(MediaKind::Raster("image/avif"))
    ));
    assert!(matches!(
        MediaKind::for_path(Path::new("a.gif")),
        Some(MediaKind::Raster("image/gif"))
    ));
    assert!(matches!(
        MediaKind::for_path(Path::new("a.svg")),
        Some(MediaKind::Svg)
    ));
    assert!(matches!(
        MediaKind::for_path(Path::new("a.ico")),
        Some(MediaKind::Ico)
    ));

    for unsupported in ["a.png", "a.jpg", "a.cbz", "a.txt", "no_ext"] {
        assert!(
            MediaKind::for_path(Path::new(unsupported)).is_none(),
            "expected None for {unsupported}"
        );
    }
}

#[test]
fn load_media_handles_raster_svg_and_ico() {
    let dir = TempDir::new("valid");
    let cancelled = AtomicBool::new(false);

    let webp = dir.path().join("sample.webp");
    fs::write(&webp, b"RIFFtestWEBP").unwrap();
    match load_media(&webp, MediaKind::Raster("image/webp"), &cancelled).unwrap() {
        Payload::Media(bytes, mime) => {
            assert_eq!(bytes.as_ref(), b"RIFFtestWEBP");
            assert_eq!(mime, "image/webp");
        }
        Payload::Ico(_) => panic!("expected Media payload"),
    }

    let svg = dir.path().join("sample.svg");
    fs::write(&svg, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    match load_media(&svg, MediaKind::Svg, &cancelled).unwrap() {
        Payload::Media(bytes, mime) => {
            assert_eq!(bytes.as_ref(), b"<svg xmlns='http://www.w3.org/2000/svg'/>");
            assert_eq!(mime, "image/svg+xml");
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
        Payload::Media(_, _) => panic!("expected Ico payload"),
    }
}

#[test]
fn load_media_handles_errors_cancellation_and_size_limit() {
    let dir = TempDir::new("errors");
    let cancelled = AtomicBool::new(false);

    // Missing file returns an error.
    let missing = dir.path().join("missing.webp");
    assert!(load_media(&missing, MediaKind::Raster("image/webp"), &cancelled).is_err());

    // Pre-cancelled flag aborts before returning payload.
    let small = dir.path().join("small.svg");
    fs::write(&small, b"<svg/>").unwrap();
    let cancelled_flag = AtomicBool::new(true);
    let err = match load_media(&small, MediaKind::Svg, &cancelled_flag) {
        Ok(_) => panic!("expected cancellation error"),
        Err(err) => err,
    };
    assert_eq!(err, "Preview cancelled.");

    // Corrupt ICO bytes surface decoder error.
    let bad_ico = dir.path().join("bad.ico");
    fs::write(&bad_ico, b"not-an-ico").unwrap();
    assert!(load_media(&bad_ico, MediaKind::Ico, &cancelled).is_err());

    // File exceeding MAX_MEDIA_BYTES is rejected via metadata guard.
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
fn color_and_foreground_helpers_match_colorref_layout() {
    assert_eq!(css_color(0x00_33_22_11), "#112233");
    assert_eq!(css_color(0x00_00_00_00), "#000000");
    assert_eq!(css_color(0x00_ff_ff_ff), "#ffffff");

    assert_eq!(rgba(0x00_33_22_11), (0x11, 0x22, 0x33, 255));
    assert_eq!(rgba(0x00_ff_80_00), (0x00, 0x80, 0xff, 255));

    assert_eq!(foreground(0x00_00_00_00), "#eeeeee");
    assert_eq!(foreground(0x00_ff_ff_ff), "#202020");
    // Exact boundary sum = 384 (128+128+128) uses strict `> 384`.
    assert_eq!(foreground(0x00_80_80_80), "#eeeeee");
    assert_eq!(foreground(0x00_80_80_81), "#202020");
}
