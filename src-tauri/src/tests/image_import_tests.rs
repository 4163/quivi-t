use super::*;
use crate::fs_fixtures::TempDir;
use image::{DynamicImage, ImageFormat};

fn assert_filename(image: &PreparedImage, bytes: &[u8], extension: &str) {
    let hash = format!("{:x}", Sha256::digest(bytes));
    assert_eq!(image.hash, hash);
    assert_eq!(image.filename, format!("drop-{hash}.{extension}"));
}

fn assert_raster(path: &Path, extension: &str) {
    let bytes = fs::read(path).unwrap();
    assert!(has_image_header(path).unwrap());
    assert_eq!(svg_text(path).unwrap(), None);
    let image = prepare(path, false, None).unwrap();
    assert_eq!(image.path, path);
    assert_eq!(fs::read(&image.path).unwrap(), bytes);
    assert_filename(&image, &bytes, extension);
}

#[test]
fn raster_captures_keep_their_bytes_and_use_the_detected_extension() {
    let scratch = TempDir::new();
    let path = scratch.path().join("capture.bin");
    let pixels = DynamicImage::new_rgb8(3, 2);
    for (format, extension) in [
        (ImageFormat::Png, "png"),
        (ImageFormat::Jpeg, "jpg"),
        (ImageFormat::Gif, "gif"),
        (ImageFormat::WebP, "webp"),
        (ImageFormat::Bmp, "bmp"),
        (ImageFormat::Ico, "ico"),
        (ImageFormat::Tiff, "tiff"),
    ] {
        pixels.save_with_format(&path, format).unwrap();
        assert_raster(&path, extension);
    }
}

#[cfg(windows)]
#[test]
fn still_and_animated_avif_captures_have_valid_dimensions() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-files/avif");
    let still = fixtures.join("still_single_frame.avif");
    let sequence = fixtures.join("export_loop1.avif");
    assert_eq!(avif_dimensions(&still).unwrap(), (196, 194));
    assert_eq!(avif_dimensions(&sequence).unwrap(), (196, 194));
    assert_raster(&still, "avif");
}

#[test]
fn sniff_capture_head_classifies_raster_svg_and_unknown_inputs() {
    let scratch = TempDir::new();
    let path = scratch.path().join("capture.bin");
    let png = DynamicImage::new_rgb8(2, 2);
    png.save_with_format(&path, ImageFormat::Png).unwrap();
    assert!(matches!(
        sniff_capture_head(&mut File::open(&path).unwrap()).unwrap(),
        CaptureHead::Raster(ImageFormat::Png)
    ));
    for content in [b"<svg/>".as_slice(), "\u{feff}  \n<?xml?><svg/>".as_bytes()] {
        fs::write(&path, content).unwrap();
        assert!(matches!(
            sniff_capture_head(&mut File::open(&path).unwrap()).unwrap(),
            CaptureHead::SvgLike
        ));
    }
    for content in [b"".as_slice(), b"plain text", b"\xff\x80"] {
        fs::write(&path, content).unwrap();
        assert!(matches!(
            sniff_capture_head(&mut File::open(&path).unwrap()).unwrap(),
            CaptureHead::Unknown
        ));
    }
}

#[test]
fn header_detection_does_not_accept_arbitrary_bytes_or_validate_truncated_png() {
    let scratch = TempDir::new();
    let path = scratch.path().join("capture.png");
    assert!(has_image_header(&path).is_err());
    for content in [b"".as_slice(), b"not a picture", b"\xff\x80"] {
        fs::write(&path, content).unwrap();
        assert!(!has_image_header(&path).unwrap());
        assert_eq!(
            svg_text(&path).err().as_deref(),
            Some("Dropped content is not a supported image")
        );
        let expected_prepare_err = if content.is_empty() {
            "Dropped image is empty or exceeds the size limit"
        } else {
            "Dropped content is not a supported image"
        };
        assert_eq!(
            prepare(&path, false, None).err().as_deref(),
            Some(expected_prepare_err)
        );
    }
    fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
    assert!(has_image_header(&path).unwrap());
    assert!(prepare(&path, false, None).is_err());
}

#[test]
fn svg_description_preserves_original_text_but_preparation_hashes_only_sanitized_bytes() {
    let scratch = TempDir::new();
    let path = scratch.path().join("capture.bin");
    let source = "\u{feff}  \n<?xml version='1.0'?><svg><script/></svg>";
    let clean = "  <svg/>";
    fs::write(&path, source).unwrap();
    assert!(has_image_header(&path).unwrap());
    assert_eq!(svg_text(&path).unwrap().as_deref(), Some(source));
    for rejected in [None, Some(""), Some("<html/>")] {
        assert!(prepare(&path, false, rejected).is_err());
    }
    let image = prepare(&path, false, Some(clean)).unwrap();
    assert_eq!(image.path, path.with_extension("svg"));
    assert_eq!(fs::read_to_string(&image.path).unwrap(), clean);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert_filename(&image, clean.as_bytes(), "svg");
}

#[test]
fn svg_input_and_sanitized_output_each_have_an_eight_mib_limit() {
    let scratch = TempDir::new();
    let path = scratch.path().join("capture.bin");
    fs::write(&path, b"<svg>\xff").unwrap();
    assert_eq!(
        svg_text(&path).err().as_deref(),
        Some("Dropped SVG is not valid UTF-8")
    );
    assert_eq!(
        prepare(&path, false, Some("<svg/>")).err().as_deref(),
        Some("Dropped SVG is not valid UTF-8")
    );

    // Valid multibyte UTF-8 split across the 64 KiB streaming validation buffer boundary.
    let mut boundary_svg = b"<svg>".to_vec();
    boundary_svg.resize(HASH_BUFFER_BYTES - 1, b' ');
    boundary_svg.extend_from_slice("é".as_bytes());
    boundary_svg.extend_from_slice(b"</svg>");
    fs::write(&path, &boundary_svg).unwrap();
    let image = prepare(&path, false, Some("<svg/>")).unwrap();
    assert_filename(&image, b"<svg/>", "svg");

    // Truncated multibyte UTF-8 at EOF fails streaming validation.
    let mut truncated = b"<svg>".to_vec();
    truncated.resize(HASH_BUFFER_BYTES - 1, b' ');
    truncated.extend_from_slice(&"é".as_bytes()[..1]);
    fs::write(&path, &truncated).unwrap();
    assert_eq!(
        prepare(&path, false, Some("<svg/>")).err().as_deref(),
        Some("Dropped SVG is not valid UTF-8")
    );

    let mut text = String::from("<svg/>");
    text.push_str(&" ".repeat(MAX_SVG_BYTES - text.len()));
    fs::write(&path, &text).unwrap();
    assert_eq!(svg_text(&path).unwrap().unwrap(), text);
    let image = prepare(&path, false, Some(&text)).unwrap();
    assert_filename(&image, text.as_bytes(), "svg");
    text.push(' ');
    assert_eq!(
        prepare(&path, false, Some(&text)).err().as_deref(),
        Some("Dropped SVG was rejected")
    );
    fs::write(&path, &text).unwrap();
    assert_eq!(
        svg_text(&path).err().as_deref(),
        Some("Dropped SVG exceeds the 8 MiB limit")
    );
    assert_eq!(
        prepare(&path, false, Some("<svg/>")).err().as_deref(),
        Some("Dropped SVG exceeds the 8 MiB limit")
    );
}

#[test]
fn byte_limits_reject_oversized_captures_before_decoding() {
    let scratch = TempDir::new();
    let path = scratch.path().join("capture.bin");
    for (dib, mib) in [(false, 128), (true, 256)] {
        File::create(&path)
            .unwrap()
            .set_len(mib * 1024 * 1024 + 1)
            .unwrap();
        assert_eq!(
            prepare(&path, dib, None).err().as_deref(),
            Some("Dropped image is empty or exceeds the size limit")
        );
    }
}

#[test]
fn pixel_limit_requires_nonzero_dimensions_and_wide_multiplication() {
    assert!(check_dimensions(8192, 8192).is_ok());
    for (width, height) in [(0, 1), (1, 0), (8192, 8193), (u32::MAX, u32::MAX)] {
        assert!(check_dimensions(width, height).is_err());
    }
}

fn bitfield_dib(header_size: u32, height: i32) -> Vec<u8> {
    let mut dib = vec![0; header_size.max(52) as usize];
    dib[..4].copy_from_slice(&header_size.to_le_bytes());
    dib[4..8].copy_from_slice(&1i32.to_le_bytes());
    dib[8..12].copy_from_slice(&height.to_le_bytes());
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32u16.to_le_bytes());
    dib[16..20].copy_from_slice(&3u32.to_le_bytes());
    dib[40..44].copy_from_slice(&0x00ff0000u32.to_le_bytes());
    dib[44..48].copy_from_slice(&0x0000ff00u32.to_le_bytes());
    dib[48..52].copy_from_slice(&0x000000ffu32.to_le_bytes());
    if header_size >= 56 {
        dib[52..56].copy_from_slice(&0xff000000u32.to_le_bytes());
    }
    dib.extend_from_slice(&[3, 2, 1, 80, 6, 5, 4, 90]);
    dib
}

#[test]
fn bitfield_dibs_preserve_row_order_channels_and_alpha_in_png() {
    let scratch = TempDir::new();
    let path = scratch.path().join("bitmap.bin");
    for size in [40, 52, 56, 108, 124] {
        for height in [-2, 2] {
            fs::write(&path, bitfield_dib(size, height)).unwrap();
            let image = prepare(&path, true, None).unwrap();
            assert_eq!(image.path, path.with_extension("png"));
            let png = fs::read(&image.path).unwrap();
            assert_filename(&image, &png, "png");
            let pixels = image::load_from_memory_with_format(&png, ImageFormat::Png)
                .unwrap()
                .into_rgba8();
            assert_eq!(pixels.dimensions(), (1, 2));
            let first = u32::from(height > 0);
            assert_eq!(
                pixels[(0, first)].0,
                [1, 2, 3, if size < 56 { 255 } else { 80 }]
            );
            assert_eq!(
                pixels[(0, 1 - first)].0,
                [4, 5, 6, if size < 56 { 255 } else { 90 }]
            );
        }
    }
}

#[test]
fn bmp_offsets_include_external_masks_and_default_or_explicit_palettes() {
    let mut dib = bitfield_dib(40, 2);
    for (depth, compression, colors, offset) in [
        (32u16, 3u32, 0u32, 52usize),
        (32, 6, 0, 56),
        (24, 0, 0, 40),
        (4, 0, 0, 104),
        (8, 0, 2, 48),
    ] {
        dib[14..16].copy_from_slice(&depth.to_le_bytes());
        dib[16..20].copy_from_slice(&compression.to_le_bytes());
        dib[32..36].copy_from_slice(&colors.to_le_bytes());
        let header = bmp_header_from_dib(&dib, offset + 8).unwrap();
        assert_eq!(&header[..2], b"BM");
        assert_eq!(&header[2..6], &(offset as u32 + 22).to_le_bytes());
        assert_eq!(&header[10..14], &(offset as u32 + 14).to_le_bytes());
        assert!(bmp_header_from_dib(&dib, offset - 1).is_err());
    }
}

#[test]
fn malformed_dib_headers_fail_before_decode() {
    let dib = bitfield_dib(124, 2);
    for len in [0, 39, 40, 123] {
        assert!(bmp_header_from_dib(&dib[..len], dib.len()).is_err());
    }
    for (offset, value) in [
        (0, 42i32),
        (4, 0),
        (4, -1),
        (8, i32::MIN),
        (8, 0),
        (8, i32::MAX),
        (14, 12),
        (16, 7),
        (32, -1),
    ] {
        let mut bad = dib.clone();
        bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(
            bmp_header_from_dib(&bad, bad.len()).is_err(),
            "offset {offset} value {value}"
        );
    }
}
