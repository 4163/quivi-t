use super::*;
use serde_json::json;
use windows::Win32::System::Com::STGMEDIUM_0;
use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE, GMEM_ZEROINIT};
use windows::Win32::UI::Shell::SHCreateMemStream;

#[test]
fn local_paths_accept_windows_paths_and_decode_only_file_urls() {
    for (input, expected) in [
        (r#"  "D:\Books\Two Words.jpg"  "#, r"D:\Books\Two Words.jpg"),
        ("'C:/50%20off.png'", "C:/50%20off.png"),
        (r"\\server\share\page.png", r"\\server\share\page.png"),
        ("file:///C:/a%20b/%E7%8C%AB.jpg", r"C:\a b\猫.jpg"),
        ("FILE://localhost/D:/a%23b.png", r"D:\a#b.png"),
        ("file://server/share/a%20b.png", r"\\server\share\a b.png"),
        ("file:C:/a%20b.png", r"C:\a b.png"),
    ] {
        assert_eq!(
            parse_local_path(input).as_deref(),
            Some(expected),
            "{input}"
        );
    }
    for input in [
        "",
        "  ",
        "relative.jpg",
        r"..\page.jpg",
        "C:page.jpg",
        "https://example.org/p.png",
        "data:image/png;base64,AA==",
    ] {
        assert_eq!(parse_local_path(input), None, "{input}");
    }
}

fn pending(id: &str, payload: Option<Payload>) -> Pending {
    Pending {
        id: id.into(),
        created: Instant::now(),
        cancelled: Arc::new(AtomicBool::new(false)),
        payload,
        consuming: false,
        acknowledged: false,
    }
}

// Registry operations take the process-wide lock themselves. Serialize the whole
// scenario separately and restore the previous state even if a check panics.
fn with_registry(test: impl FnOnce()) {
    static SERIAL: Mutex<()> = Mutex::new(());
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = Registry {
        installed: false,
        enabled: false,
        worker_running: false,
        pending: None,
    };
    std::mem::swap(&mut *registry().lock().unwrap(), &mut state);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
    *registry().lock().unwrap() = state;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn capture(dib: bool, content: &[u8]) -> Capture {
    let (capture, mut file) = new_capture(dib).unwrap();
    file.write_all(content).unwrap();
    capture
}

#[test]
fn source_and_unacknowledged_capture_have_distinct_timeouts() {
    let mut item = pending("current", None);
    assert!(!item.expired(true));
    item.created -= Duration::from_secs(65);
    assert!(item.expired(true));
    assert!(!item.expired(false));
    item.created -= Duration::from_secs(60);
    assert!(item.expired(false));
    item.acknowledged = true;
    assert!(!item.expired(false));
    assert!(item.expired(true));
}

#[test]
fn shutdown_disables_the_target_and_cancels_a_pending_transfer() {
    with_registry(|| {
        assert!(enable().is_err());
        registry().lock().unwrap().installed = true;
        enable().unwrap();
        assert!(registry().lock().unwrap().enabled);
        let item = pending("current", None);
        let cancelled = item.cancelled.clone();
        registry().lock().unwrap().pending = Some(item);
        assert_eq!(
            describe("current").err().as_deref(),
            Some("Drop content is not ready")
        );
        assert!(claim("current").is_err());
        shutdown();
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(!registry().lock().unwrap().enabled);
        assert!(registry().lock().unwrap().pending.is_none());
    });
}

#[test]
fn drop_events_and_non_capture_descriptions_match_the_import_payloads() {
    let event = DropEvent {
        phase: "ready",
        drop_id: Some("current".into()),
        message: None,
    };
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        json!({
            "phase": "ready", "dropId": "current", "message": null
        })
    );
    with_registry(|| {
        let url = "https://example.org/a.png";
        let path = r"C:\a.png";
        for (payload, expected) in [
            (
                Payload::Path(path.into()),
                json!({"kind":"path", "path":path}),
            ),
            (Payload::Url(url.into()), json!({"kind":"url", "url":url})),
        ] {
            registry().lock().unwrap().pending = Some(pending("current", Some(payload)));
            assert!(claim("current").is_err());
            let description = describe("current").unwrap();
            assert_eq!(serde_json::to_value(description).unwrap(), expected);
            assert!(
                registry()
                    .lock()
                    .unwrap()
                    .pending
                    .as_ref()
                    .unwrap()
                    .acknowledged
            );
            release("current");
            assert!(describe("current").is_err());
        }
    });
}

#[test]
fn failed_description_never_acknowledges_or_revives_cancelled_content() {
    with_registry(|| {
        let item = pending(
            "current",
            Some(Payload::Capture(capture(false, b"invalid"))),
        );
        let cancelled = item.cancelled.clone();
        registry().lock().unwrap().pending = Some(item);
        assert!(describe("current").is_err());
        assert!(
            !registry()
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .acknowledged
        );
        cancelled.store(true, Ordering::SeqCst);
        assert!(claim("current").is_err());
        assert_eq!(
            describe("current").err().as_deref(),
            Some("Drop is expired or already consumed")
        );
    });
}

#[test]
fn capture_can_be_claimed_once_and_the_lease_cleans_up_the_sanitized_copy() {
    with_registry(|| {
        let image = capture(false, b"<svg><title>original</title></svg>");
        let path = image.path.clone();
        let item = pending("current", Some(Payload::Capture(image)));
        let cancelled = item.cancelled.clone();
        registry().lock().unwrap().pending = Some(item);
        release("stale");
        assert!(describe("stale").is_err());
        assert!(claim("stale").is_err());
        assert_eq!(
            serde_json::to_value(describe("current").unwrap()).unwrap(),
            json!({"kind":"capture", "svgText":"<svg><title>original</title></svg>"})
        );
        let lease = claim("current").unwrap();
        assert!(Arc::ptr_eq(&lease.cancelled, &cancelled));
        assert!(!cancelled.load(Ordering::SeqCst));
        assert!(describe("current").is_err());
        assert!(claim("current").is_err());
        let prepared =
            crate::image_import::prepare(&lease.capture.path, false, Some("<svg/>")).unwrap();
        assert!(prepared.path.exists());
        drop(lease);
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(registry().lock().unwrap().pending.is_none());
        assert!(!path.exists());
        assert!(!prepared.path.exists());
    });
}

#[test]
fn release_cancels_the_lease_without_deleting_its_files_or_releasing_the_next_drop() {
    with_registry(|| {
        let image = capture(true, b"dib");
        let path = image.path.clone();
        let png = path.with_extension("png");
        fs::write(&png, b"png").unwrap();
        registry().lock().unwrap().pending = Some(pending("first", Some(Payload::Capture(image))));
        assert_eq!(
            serde_json::to_value(describe("first").unwrap()).unwrap(),
            json!({"kind":"capture", "svgText": null})
        );
        let lease = claim("first").unwrap();
        assert!(lease.capture.dib);
        release("first");
        assert!(lease.cancelled.load(Ordering::SeqCst));
        assert!(path.exists() && png.exists());
        registry().lock().unwrap().pending =
            Some(pending("next", Some(Payload::Path("next.png".into()))));
        drop(lease);
        assert!(!path.exists() && !png.exists());
        assert!(describe("next").is_ok());
    });
}

#[test]
fn global_memory_staging_checks_bounds_and_preserves_bitmap_bytes() {
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 64) }.unwrap();
    let medium = Medium(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: handle },
        ..Default::default()
    });
    let size = unsafe { GlobalSize(handle) };
    assert!(size >= 64);
    let ptr = unsafe { GlobalLock(handle) };
    assert!(!ptr.is_null());
    // The medium owns the allocation until stage_medium releases it.
    unsafe {
        ptr.cast::<u8>().write(0x35);
        ptr.cast::<u8>().add(size - 1).write(0x79);
        let _ = GlobalUnlock(handle);
    }
    assert!(global_bytes(handle, size - 1).is_err());
    let staged = stage_medium(medium, true, &AtomicBool::new(false)).unwrap();
    assert!(staged.dib);
    let bytes = fs::read(&staged.path).unwrap();
    assert_eq!(bytes.len(), size);
    assert_eq!((bytes[0], bytes[size - 1]), (0x35, 0x79));
}

#[test]
fn staging_a_memory_stream_copies_the_tail_and_honors_cancellation() {
    let _apartment = ComApartment::new().unwrap();
    let mut bytes = vec![0x15; STREAM_CHUNK_BYTES];
    bytes.extend_from_slice(b"tail");
    let medium = || {
        let stream = unsafe { SHCreateMemStream(Some(&bytes)) }.unwrap();
        Medium(STGMEDIUM {
            tymed: TYMED_ISTREAM.0 as u32,
            u: STGMEDIUM_0 {
                pstm: std::mem::ManuallyDrop::new(Some(stream)),
            },
            ..Default::default()
        })
    };
    let staged = stage_medium(medium(), false, &AtomicBool::new(false)).unwrap();
    assert!(!staged.dib);
    assert_eq!(fs::read(&staged.path).unwrap(), bytes);
    assert_eq!(
        stage_medium(medium(), false, &AtomicBool::new(true))
            .err()
            .as_deref(),
        Some("Drop cancelled")
    );
}
