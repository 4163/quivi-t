use super::*;
use crate::fs_fixtures::TempDir;
use std::time::Instant;

fn fixture(width: u32, height: u32) -> image::RgbImage {
    image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([
            ((x / 17 + y / 23) % 256) as u8,
            ((x / 31 + y / 11) % 256) as u8,
            ((x / 7 + y / 37) % 256) as u8,
        ])
    })
}

fn expected_pixels(source: &image::RgbImage, desc: &TileDescramble) -> image::RgbImage {
    let align = desc.align.unwrap_or(1).max(1);
    let tile_w = (source.width() / align * align) / desc.cols;
    let tile_h = (source.height() / align * align) / desc.rows;
    image::RgbImage::from_fn(source.width(), source.height(), |x, y| {
        if x >= tile_w * desc.cols || y >= tile_h * desc.rows {
            return *source.get_pixel(x, y);
        }
        let destination = (y / tile_h * desc.cols + x / tile_w) as usize;
        let source_tile = desc.order[destination];
        *source.get_pixel(
            source_tile % desc.cols * tile_w + x % tile_w,
            source_tile / desc.cols * tile_h + y % tile_h,
        )
    })
}

#[test]
fn descramble_generated_1600x2182_timing_and_pixel_parity() {
    let temp = TempDir::new();
    let path = temp.0.join("tiles.png");
    let source = fixture(1600, 2182);
    let desc = TileDescramble {
        cols: 4,
        rows: 4,
        order: vec![12, 5, 13, 6, 7, 10, 3, 1, 9, 14, 8, 2, 4, 0, 11, 15],
        align: Some(8),
    };
    let expected = expected_pixels(&source, &desc);
    let mut durations = Vec::new();
    for _ in 0..3 {
        source.save(&path).unwrap();
        let start = Instant::now();
        apply_tile_descramble(&path, &desc).unwrap();
        durations.push(start.elapsed().as_secs_f64() * 1000.0);
        let actual = image::open(&path).unwrap().to_rgb8();
        assert_eq!(actual.dimensions(), (1600, 2182));
        assert!(
            actual.as_raw() == expected.as_raw(),
            "descrambled pixels differ"
        );
    }
    durations.sort_by(f64::total_cmp);
    println!(
        "u03_descramble width=1600 height=2182 format=png iterations=3 median_ms={:.3} min_ms={:.3} max_ms={:.3}",
        durations[1], durations[0], durations[2]
    );
}

#[test]
fn descramble_preserves_all_remainder_pixels_and_pull_order() {
    let temp = TempDir::new();
    for align in [None, Some(0), Some(1), Some(8)] {
        let source = fixture(35, 29);
        let path = temp.0.join("remainder.png");
        source.save(&path).unwrap();
        let desc = TileDescramble {
            cols: 3,
            rows: 2,
            order: vec![2, 0, 5, 1, 3, 4],
            align,
        };
        apply_tile_descramble(&path, &desc).unwrap();
        assert_eq!(
            image::open(&path).unwrap().to_rgb8(),
            expected_pixels(&source, &desc)
        );
    }
}

#[test]
fn descramble_rejects_invalid_grids_without_overwriting_input() {
    let temp = TempDir::new();
    let path = temp.0.join("input.png");
    fixture(4, 4).save(&path).unwrap();
    let original = fs::read(&path).unwrap();
    for (cols, rows, order, align, message) in [
        (0, 2, vec![], None, "at least 1"),
        (2, 0, vec![], None, "at least 1"),
        (2, 2, vec![0, 1, 2], None, "length"),
        (2, 2, vec![0, 1, 2, 4], None, "out of range"),
        (2, 2, vec![0, 1, 2, 2], None, "duplicate"),
        (5, 1, vec![0, 1, 2, 3, 4], None, "too small"),
        (2, 2, vec![0, 1, 2, 3], Some(8), "too small"),
    ] {
        let desc = TileDescramble {
            cols,
            rows,
            order,
            align,
        };
        assert!(apply_tile_descramble(&path, &desc)
            .unwrap_err()
            .contains(message));
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn descramble_reports_missing_and_invalid_image_files() {
    let temp = TempDir::new();
    let path = temp.0.join("invalid.png");
    let desc = TileDescramble {
        cols: 1,
        rows: 1,
        order: vec![0],
        align: None,
    };
    assert!(apply_tile_descramble(&path, &desc)
        .unwrap_err()
        .contains("Failed to read"));
    fs::write(&path, b"not an image").unwrap();
    assert!(apply_tile_descramble(&path, &desc)
        .unwrap_err()
        .contains("Failed to detect"));
    fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
    assert!(apply_tile_descramble(&path, &desc)
        .unwrap_err()
        .contains("Failed to decode"));
}

#[test]
fn descramble_jpeg_matches_independently_permuted_reencoding() {
    let temp = TempDir::new();
    let path = temp.0.join("tiles.jpg");
    fixture(35, 29).save(&path).unwrap();
    let decoded = image::open(&path).unwrap().to_rgb8();
    let desc = TileDescramble {
        cols: 2,
        rows: 2,
        order: vec![3, 0, 1, 2],
        align: Some(8),
    };
    let expected = expected_pixels(&decoded, &desc);
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, DESCRAMBLE_JPEG_QUALITY)
        .encode_image(&expected)
        .unwrap();
    apply_tile_descramble(&path, &desc).unwrap();
    assert_eq!(fs::read(&path).unwrap(), encoded);
}

#[test]
fn extractor_cache_refresh_fallback_and_cleanup_use_explicit_root() {
    let temp = TempDir::new();
    let path = temp.0.join("sites/example.js");
    for source in ["export const version = 1;", "export const version = 2;", ""] {
        assert_eq!(
            resolve_remote_extractor_text(&path, Ok(source.to_owned())).unwrap(),
            source
        );
        assert_eq!(read_cached_extractor_text(&path).unwrap(), source);
        assert_eq!(
            resolve_remote_extractor_text(&path, Err("offline".into())).unwrap(),
            source
        );
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}

#[test]
fn extractor_cache_failure_keeps_successful_remote_source() {
    let temp = TempDir::new();
    let blocker = temp.0.join("file");
    fs::write(&blocker, b"occupied").unwrap();
    let path = blocker.join("site.js");
    assert_eq!(
        resolve_remote_extractor_text(&path, Ok("remote".into())).unwrap(),
        "remote"
    );
    let error = resolve_remote_extractor_text(&path, Err("offline".into())).unwrap_err();
    assert_eq!(error, "offline. No cached extractor source is available");
}

#[test]
fn extractor_path_validation_is_independent_of_current_directory() {
    for path in ["manifest.json", "sites/example.js", "sites/nested/site.js"] {
        assert!(is_safe_extractor_path(path), "{path}");
    }
    for path in [
        "",
        "../site.js",
        "sites/../site.js",
        "C:\\site.js",
        "/site.js",
        "manifest.txt",
        "sites/site.JS",
    ] {
        assert!(!is_safe_extractor_path(path), "{path}");
    }
}

#[test]
fn header_limits_accept_exact_boundaries_and_reject_overflow() {
    let mut headers: HashMap<String, String> = (0..HEADER_MAP_MAX_ENTRIES)
        .map(|index| (format!("X-{index}"), "x".repeat(HEADER_VALUE_MAX_LEN)))
        .collect();
    assert_eq!(
        sanitize_headers(&headers).unwrap().len(),
        HEADER_MAP_MAX_ENTRIES
    );
    headers.insert("X-overflow".into(), String::new());
    assert!(sanitize_headers(&headers).unwrap_err().contains("Too many"));
    headers.clear();
    headers.insert("X-value".into(), "x".repeat(HEADER_VALUE_MAX_LEN + 1));
    assert!(sanitize_headers(&headers).unwrap_err().contains("exceeds"));
    for name in ["HOST", "Cookie", "aUtHoRiZaTiOn", "Content-Length"] {
        assert!(sanitize_headers(&HashMap::from([(name.into(), String::new())])).is_err());
    }
}

#[test]
fn image_magic_reads_only_header_and_normalizes_extension() {
    let temp = TempDir::new();
    let path = temp.0.join("image.png");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[0; 64]);
    fs::write(&path, &bytes).unwrap();
    assert_eq!(read_head(path.to_str().unwrap()).unwrap(), bytes[..16]);
    verify_image_magic(path.to_string_lossy().into_owned(), ".PNG".into()).unwrap();
    assert!(verify_image_magic(path.to_string_lossy().into_owned(), "jpeg".into()).is_err());
    fs::write(&path, b"BM").unwrap();
    assert_eq!(read_head(path.to_str().unwrap()).unwrap(), b"BM");
    verify_image_magic(path.to_string_lossy().into_owned(), "dib".into()).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(read_head(path.to_str().unwrap())
        .unwrap_err()
        .contains("Failed to open"));
}

#[test]
fn image_magic_signature_matrix_covers_aliases_and_minimum_lengths() {
    for (head, extensions) in [
        (&b"\x89PNG\r\n\x1a\n"[..], &["png", "apng"][..]),
        (&b"\xff\xd8"[..], &["jpg", "jpeg", "jfif"][..]),
        (&b"GIF87a"[..], &["gif"][..]),
        (&b"GIF89a"[..], &["gif"][..]),
        (&b"BM"[..], &["bmp", "dib"][..]),
        (&b"RIFF....WEBP"[..], &["webp"][..]),
        (&b"....ftypavif"[..], &["avif"][..]),
        (&b"II\x2a\x00"[..], &["tif", "tiff"][..]),
        (&b"MM\x00\x2a"[..], &["tif", "tiff"][..]),
        (&b"II\x2b\x00"[..], &["tif", "tiff"][..]),
        (&b"MM\x00\x2b"[..], &["tif", "tiff"][..]),
    ] {
        for extension in extensions {
            assert!(check_image_magic_head(head, extension), "{extension}");
            assert!(
                !check_image_magic_head(&head[..head.len() - 1], extension),
                "{extension}"
            );
            assert!(
                !check_image_magic_head(b"<!doctype html>", extension),
                "{extension}"
            );
        }
    }
    assert!(check_image_magic_head(b"", "unknown"));
}

#[test]
fn threshold_event_payload_keeps_camel_case_keys() {
    assert_eq!(
        serde_json::to_value(DownloadThresholdEvent {
            request_id: "page-7",
            queue_generation: 42
        })
        .unwrap(),
        serde_json::json!({"requestId": "page-7", "queueGeneration": 42})
    );
}

#[test]
fn cancel_scope_isolates_independent_scopes_and_unscoped_tokens() {
    let flag = DownloadCancelFlag::new();
    let gallery_a = flag.token(Some("gallery-a"));
    let gallery_a_peer = flag.token(Some(" gallery-a "));
    let raw_b = flag.token(Some("raw-b"));
    let unscoped = flag.token(None);

    assert!(!gallery_a.is_cancelled());
    assert!(!gallery_a_peer.is_cancelled());
    assert!(!raw_b.is_cancelled());
    assert!(!unscoped.is_cancelled());

    flag.cancel_scope("gallery-a");

    assert!(gallery_a.is_cancelled());
    assert!(gallery_a_peer.is_cancelled());
    assert!(!raw_b.is_cancelled());
    assert!(!unscoped.is_cancelled());

    // A new download started in the cancelled scope after cancel is not cancelled.
    let gallery_a_next = flag.token(Some("gallery-a"));
    assert!(!gallery_a_next.is_cancelled());

    // Cancelling an unrelated or unknown scope leaves active tokens intact.
    flag.cancel_scope("nonexistent-scope");
    assert!(!gallery_a_next.is_cancelled());
    assert!(!raw_b.is_cancelled());
    assert!(!unscoped.is_cancelled());
}

#[test]
fn cancel_all_and_blank_scope_cancel_all_active_tokens() {
    let flag = DownloadCancelFlag::default();
    let scoped_a = flag.token(Some("gallery-a"));
    let scoped_b = flag.token(Some("raw-b"));
    let unscoped = flag.token(None);

    flag.cancel_all();

    assert!(scoped_a.is_cancelled());
    assert!(scoped_b.is_cancelled());
    assert!(unscoped.is_cancelled());

    // New tokens issued after cancel_all start uncancelled.
    let next_scoped = flag.token(Some("gallery-a"));
    let next_unscoped = flag.token(None);
    assert!(!next_scoped.is_cancelled());
    assert!(!next_unscoped.is_cancelled());

    // Empty/whitespace scope delegates to cancel_all for backward compatibility.
    flag.cancel_scope("   ");
    assert!(next_scoped.is_cancelled());
    assert!(next_unscoped.is_cancelled());
}
