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
    assert_eq!(
        durations[1] < 1000.0,
        true,
        "expected >= 2x faster than 2000.917 ms baseline, got {:.3} ms",
        durations[1]
    );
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
    let (head, len) = read_head(path.to_str().unwrap()).unwrap();
    assert_eq!(&head[..len], &bytes[..16]);
    verify_image_magic(path.to_str().unwrap(), ".PNG").unwrap();
    assert!(verify_image_magic(path.to_str().unwrap(), "jpeg").is_err());
    fs::write(&path, b"BM").unwrap();
    let (head, len) = read_head(path.to_str().unwrap()).unwrap();
    assert_eq!(&head[..len], b"BM");
    verify_image_magic(path.to_str().unwrap(), "dib").unwrap();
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

#[test]
fn local_extractor_reads_from_explicit_dir_without_cwd() {
    let temp = TempDir::new();
    let extractors_dir = temp.0.join("extractors");
    fs::create_dir(&extractors_dir).unwrap();
    fs::write(
        extractors_dir.join("manifest.json"),
        r#"{"version":1,"extractors":[]}"#,
    )
    .unwrap();
    let loaded = read_local_extractor(&extractors_dir, "manifest.json")
        .unwrap()
        .unwrap();
    assert!(loaded.contains("\"extractors\""));
    assert!(read_local_extractor(&extractors_dir, "missing.js").is_none());
}

#[test]
fn xor_key_cycles_across_chunk_boundary_and_ignores_empty_key() {
    let key = [0xAA, 0xBB, 0xCC];
    let mut data = [0u8; 5];
    let mut offset = 0usize;
    apply_xor_chunk(&mut data, &key, &mut offset);
    assert_eq!(data, [0xAA, 0xBB, 0xCC, 0xAA, 0xBB]);

    let mut data2 = [0u8; 4];
    apply_xor_chunk(&mut data2, &key, &mut offset);
    assert_eq!(data2, [0xCC, 0xAA, 0xBB, 0xCC]);

    let mut untouched = [1u8, 2, 3];
    apply_xor_chunk(&mut untouched, &[], &mut offset);
    assert_eq!(untouched, [1u8, 2, 3]);
}

#[test]
fn read_bounded_enforces_text_and_binary_limits() {
    let min_text_bytes = 2 * 1024 * 1024;
    assert!(MAX_FETCH_TEXT_BYTES >= min_text_bytes);
    assert!(MAX_FETCH_BYTES > MAX_FETCH_TEXT_BYTES);

    let github_like = vec![b'a'; min_text_bytes];
    assert_eq!(
        read_bounded(
            github_like.as_slice(),
            MAX_FETCH_TEXT_BYTES,
            Some(github_like.len() as u64),
            "Response body",
        )
        .unwrap()
        .len(),
        min_text_bytes
    );

    let exact = b"12345";
    assert_eq!(
        read_bounded(exact.as_slice(), 5, Some(5), "Response body").unwrap(),
        exact
    );
    assert!(read_bounded(&b""[..], 5, Some(6), "Response body")
        .unwrap_err()
        .contains("exceeds 5 byte limit"));
    assert!(read_bounded(&b"123456"[..], 5, None, "Response body")
        .unwrap_err()
        .contains("exceeds 5 byte limit"));
}

#[test]
fn download_temp_path_stages_hidden_tmp_sibling_on_same_volume() {
    let temp = TempDir::new();
    let dest = temp.0.join("page001.png");
    let staged = download_temp_path(&dest);
    assert_eq!(staged.parent(), Some(temp.0.as_path()));
    let name = staged.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with('.'));
    assert!(name.ends_with(".tmp"));

    let bare = download_temp_path(Path::new("page001.png"));
    assert_eq!(bare.parent(), Some(Path::new(".")));
    assert!(bare
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .ends_with(".tmp"));
}

#[test]
fn stream_download_body_handles_multi_chunk_xor_threshold_and_relocation_abort() {
    let payload: Vec<u8> = (0..(DOWNLOAD_CHUNK_SIZE * 4 + 137))
        .map(|i| (i % 251) as u8)
        .collect();
    let key = [0x5A, 0xA5, 0x3C];
    let flag = DownloadCancelFlag::new();
    let token = flag.token(Some("stream"));
    let mut out = Vec::new();
    let mut relocation_checks = 0usize;
    let mut threshold_seen = None;

    stream_download_body(
        payload.as_slice(),
        &mut out,
        Some(&key),
        Some(DOWNLOAD_CHUNK_SIZE as u64 * 2),
        Some("req-1"),
        Some(7),
        &token,
        || {
            relocation_checks += 1;
            Ok(())
        },
        |event| {
            threshold_seen = Some((event.request_id.to_owned(), event.queue_generation));
        },
    )
    .unwrap();

    assert!(relocation_checks >= 5);
    assert_eq!(threshold_seen, Some(("req-1".to_owned(), 7)));
    let expected: Vec<u8> = payload
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ key[i % key.len()])
        .collect();
    assert_eq!(out, expected);

    // Relocation active mid-stream aborts without reading the rest of the body.
    let mut checks = 0usize;
    let mut partial = Vec::new();
    let err = stream_download_body(
        payload.as_slice(),
        &mut partial,
        None,
        None,
        None,
        None,
        &token,
        || {
            checks += 1;
            if checks == 2 {
                Err("Library relocation is in progress. The pending write was cancelled.".into())
            } else {
                Ok(())
            }
        },
        |_| {},
    )
    .unwrap_err();
    assert!(err.contains("Library relocation is in progress"));
    assert_eq!(partial.len(), DOWNLOAD_CHUNK_SIZE);
}

#[test]
fn download_to_file_uses_same_volume_tmp_and_single_scope_check() {
    use std::net::TcpListener;

    let temp = TempDir::new();
    let dest = temp.0.join("sub").join("page.bin");
    let body = vec![0x42u8; DOWNLOAD_CHUNK_SIZE * 3 + 9];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body_clone = body.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req = [0u8; 1024];
        let _ = stream.read(&mut req);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body_clone.len()
        );
        stream.write_all(header.as_bytes()).unwrap();
        stream.write_all(&body_clone).unwrap();
    });

    let flag = DownloadCancelFlag::new();
    let token = flag.token(Some("loopback"));
    let url = format!("http://{addr}/page.bin");
    let mut threshold_fired = false;
    download_to_file(
        &url,
        dest.to_str().unwrap(),
        Some("req-loop"),
        Some(3),
        Some(50),
        None,
        None,
        None,
        &token,
        |event| {
            assert_eq!(event.request_id, "req-loop");
            assert_eq!(event.queue_generation, 3);
            threshold_fired = true;
        },
    )
    .unwrap();
    server.join().unwrap();

    assert!(threshold_fired);
    assert_eq!(fs::read(&dest).unwrap(), body);
    // Only the final destination file remains (no stray .tmp sibling).
    assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn descramble_rgba8_preserves_alpha_and_remainder_pixels() {
    let temp = TempDir::new();
    let path = temp.0.join("alpha.png");
    let source = image::RgbaImage::from_fn(35, 29, |x, y| {
        image::Rgba([
            ((x * 7) % 256) as u8,
            ((y * 11) % 256) as u8,
            ((x + y) % 256) as u8,
            ((x * 3 + y * 5) % 256) as u8,
        ])
    });
    source.save(&path).unwrap();
    let desc = TileDescramble {
        cols: 3,
        rows: 2,
        order: vec![5, 2, 0, 4, 1, 3],
        align: Some(8),
    };
    let align = 8;
    let tile_w = (source.width() / align * align) / desc.cols;
    let tile_h = (source.height() / align * align) / desc.rows;
    let expected = image::RgbaImage::from_fn(source.width(), source.height(), |x, y| {
        if x >= tile_w * desc.cols || y >= tile_h * desc.rows {
            return *source.get_pixel(x, y);
        }
        let destination = (y / tile_h * desc.cols + x / tile_w) as usize;
        let source_tile = desc.order[destination];
        *source.get_pixel(
            source_tile % desc.cols * tile_w + x % tile_w,
            source_tile / desc.cols * tile_h + y % tile_h,
        )
    });
    apply_tile_descramble(&path, &desc).unwrap();
    let actual = image::open(&path).unwrap().to_rgba8();
    assert_eq!(actual.as_raw(), expected.as_raw());
}

#[test]
fn descramble_rejects_dimensions_exceeding_image_limits() {
    let temp = TempDir::new();
    let path = temp.0.join("huge.png");
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(DESCRAMBLE_MAX_DIMENSION + 1).to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png.extend_from_slice(&ihdr);
    png.extend_from_slice(&0u32.to_be_bytes());
    fs::write(&path, &png).unwrap();

    let desc = TileDescramble {
        cols: 1,
        rows: 1,
        order: vec![0],
        align: None,
    };
    let err = apply_tile_descramble(&path, &desc).unwrap_err();
    assert!(err.contains("Failed to decode"), "{err}");
}

#[test]
fn library_write_scope_single_call_resolves_active_outside_and_retired() {
    if !crate::fs_fixtures::in_config_subprocess("QUIVIT_NETWORK_SCOPE_CHILD", |root| {
        serde_json::json!({
            "frontend_data": {
                "library_path": root.join("Library"),
                "retired_library_paths": [root.join("Retired")]
            }
        })
    }) {
        return;
    }
    let base = crate::config::override_config_dir().unwrap();
    let root = crate::config::configured_library_dir().unwrap();
    assert_eq!(
        crate::library::ensure_library_write_allowed_scoped(&root.join("page.png")).unwrap(),
        Some(root)
    );
    assert_eq!(
        crate::library::ensure_library_write_allowed_scoped(&base.join("outside/page.png"))
            .unwrap(),
        None
    );
    assert!(
        crate::library::ensure_library_write_allowed_scoped(&base.join("Retired/page.png"))
            .is_err()
    );
    assert!(crate::library::ensure_relocation_inactive_in_process().is_ok());
}
