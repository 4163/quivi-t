use super::ole_receive::{
    cleanup_abandoned_captures_in, copy_with_limit_and_cancel, new_capture,
    parse_abandoned_capture_pid, stage_data_uri_with_limit, stage_medium, Formats,
    GlobalLockGuard, Medium, STREAM_CHUNK_BYTES,
};
use super::registry::{
    describe_with, registry, run_watchdog_with, Payload, Pending, Registry, RegistrySync,
    WorkerExitGuard,
};
use super::*;
use crate::fs_fixtures::TempDir;
use crate::library::CapturePublishError;
use crate::models::DropEvent;
use crate::platform::gdi::ScopedComInit;
use serde_json::json;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::Com::{
    STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL, TYMED_ISTREAM, TYMED_NULL,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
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
    let mut state = Registry::new();
    std::mem::swap(&mut *registry().lock(), &mut state);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
    *registry().lock() = state;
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
        registry().lock().installed = true;
        enable().unwrap();
        assert!(registry().lock().enabled);
        let item = pending("current", None);
        let cancelled = item.cancelled.clone();
        registry().lock().pending = Some(item);
        assert_eq!(
            describe("current").err().as_deref(),
            Some("Drop content is not ready")
        );
        assert!(claim("current").is_err());
        shutdown();
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(!registry().lock().enabled);
        assert!(registry().lock().pending.is_none());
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
            registry().lock().pending = Some(pending("current", Some(payload)));
            assert!(claim("current").is_err());
            let description = describe("current").unwrap();
            assert_eq!(serde_json::to_value(description).unwrap(), expected);
            assert!(registry().lock().pending.as_ref().unwrap().acknowledged);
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
        registry().lock().pending = Some(item);
        assert!(describe("current").is_err());
        assert!(!registry().lock().pending.as_ref().unwrap().acknowledged);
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
        registry().lock().pending = Some(item);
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
        assert!(registry().lock().pending.is_none());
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
        registry().lock().pending = Some(pending("first", Some(Payload::Capture(image))));
        assert_eq!(
            serde_json::to_value(describe("first").unwrap()).unwrap(),
            json!({"kind":"capture", "svgText": null})
        );
        let lease = claim("first").unwrap();
        assert!(lease.capture.dib);
        release("first");
        assert!(lease.cancelled.load(Ordering::SeqCst));
        assert!(path.exists() && png.exists());
        registry().lock().pending =
            Some(pending("next", Some(Payload::Path("next.png".into()))));
        drop(lease);
        assert!(!path.exists() && !png.exists());
        assert!(describe("next").is_ok());
    });
}

#[test]
fn describe_releases_registry_lock_during_svg_text_and_rechecks_lease() {
    with_registry(|| {
        let image = capture(false, b"<svg><title>unlocked</title></svg>");
        registry().lock().pending = Some(pending("current", Some(Payload::Capture(image))));
        let lock_acquired_inside = AtomicBool::new(false);
        let payload = describe_with("current", |path| {
            // Re-locking on the same thread would deadlock if describe held the mutex.
            let state = registry().lock();
            assert_eq!(state.pending.as_ref().map(|p| p.id.as_str()), Some("current"));
            assert!(!state.pending.as_ref().unwrap().acknowledged);
            lock_acquired_inside.store(true, Ordering::SeqCst);
            drop(state);
            crate::image_import::svg_text(path)
        })
        .unwrap();
        assert!(lock_acquired_inside.load(Ordering::SeqCst));
        assert_eq!(
            serde_json::to_value(payload).unwrap(),
            json!({"kind":"capture", "svgText":"<svg><title>unlocked</title></svg>"})
        );
        assert!(registry().lock().pending.as_ref().unwrap().acknowledged);
    });

    with_registry(|| {
        let image = capture(false, b"<svg/>");
        registry().lock().pending = Some(pending("released", Some(Payload::Capture(image))));
        let err = describe_with("released", |_| {
            release("released");
            Ok(Some("<svg/>".into()))
        })
        .err();
        assert_eq!(err.as_deref(), Some("Drop is expired or already consumed"));
        assert!(registry().lock().pending.is_none());
    });

    with_registry(|| {
        let image = capture(false, b"<svg/>");
        registry().lock().pending = Some(pending("claimed", Some(Payload::Capture(image))));
        let mut lease_slot = None;
        let err = describe_with("claimed", |_| {
            lease_slot = Some(claim("claimed").unwrap());
            Ok(Some("<svg/>".into()))
        })
        .err();
        assert_eq!(err.as_deref(), Some("Drop is expired or already consumed"));
        drop(lease_slot);
    });
}

#[test]
fn registry_sync_recovers_from_poisoned_mutex() {
    let sync = Arc::new(RegistrySync::new());
    let poisoned = sync.clone();
    let handle = std::thread::spawn(move || {
        let mut guard = poisoned.lock();
        guard.installed = true;
        panic!("simulated panic while holding registry lock");
    });
    assert!(handle.join().is_err());
    let guard = sync.lock();
    assert!(guard.installed);
}

#[test]
fn watchdog_blocks_when_idle_expires_pending_and_exits_cleanly_on_shutdown() {
    let sync = Arc::new(RegistrySync::new());
    let waits = Arc::new(AtomicUsize::new(0));
    let (expired_tx, expired_rx) = mpsc::channel();

    let spawn_watchdog = |sync: Arc<RegistrySync>,
                          waits: Arc<AtomicUsize>,
                          expired_tx: mpsc::Sender<String>| {
        sync.lock().shutdown = false;
        sync.lock().watchdog_running = true;
        std::thread::spawn(move || {
            run_watchdog_with(
                &sync,
                Duration::from_millis(40),
                Duration::from_millis(80),
                move || {
                    waits.fetch_add(1, Ordering::SeqCst);
                },
                move |id| {
                    let _ = expired_tx.send(id);
                },
            );
        })
    };

    let handle = spawn_watchdog(sync.clone(), waits.clone(), expired_tx.clone());
    let deadline = Instant::now() + Duration::from_secs(1);
    while waits.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(waits.load(Ordering::SeqCst), 1);

    // Stay idle well past the active timeout; condvar wait must not poll.
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(waits.load(Ordering::SeqCst), 1);
    assert!(expired_rx.try_recv().is_err());

    // Queue a pending transfer and verify timely expiry cancels it.
    let item = pending("expiring", None);
    let cancelled = item.cancelled.clone();
    {
        let mut state = sync.lock();
        state.worker_running = true;
        state.pending = Some(item);
        sync.notify_all();
    }
    assert_eq!(
        expired_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        "expiring"
    );
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(sync.lock().pending.is_none());

    // Shutdown wakes the idle condvar and exits cleanly.
    {
        let mut state = sync.lock();
        state.shutdown = true;
        sync.notify_all();
    }
    handle.join().unwrap();
    assert!(!sync.lock().watchdog_running);

    // Re-initializing a fresh watchdog after shutdown works without stale flags.
    let handle2 = spawn_watchdog(sync.clone(), waits.clone(), expired_tx);
    {
        let mut state = sync.lock();
        state.shutdown = true;
        sync.notify_all();
    }
    handle2.join().unwrap();
    assert!(!sync.lock().watchdog_running);
}

#[test]
fn formats_cache_returns_one_static_instance() {
    assert!(std::ptr::eq(Formats::cached(), Formats::cached()));
}

#[test]
fn global_memory_staging_streams_without_copy_checks_bounds_and_honors_cancel() {
    let total_len = STREAM_CHUNK_BYTES + 17;
    let alloc_medium = || {
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_len) }.unwrap();
        let size = unsafe { GlobalSize(handle) };
        assert!(size >= total_len);
        let ptr = unsafe { GlobalLock(handle) };
        assert!(!ptr.is_null());
        unsafe {
            ptr.cast::<u8>().write(0x35);
            ptr.cast::<u8>().add(size - 1).write(0x79);
            let _ = GlobalUnlock(handle);
        }
        let medium = Medium(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: handle },
            ..Default::default()
        });
        (medium, handle, size)
    };

    let (medium, handle, size) = alloc_medium();
    assert!(GlobalLockGuard::lock(handle, size - 1).is_err());
    {
        let guard = GlobalLockGuard::lock(handle, size).unwrap();
        let slice = guard.as_slice();
        assert_eq!(slice.len(), size);
        assert_eq!((slice[0], slice[size - 1]), (0x35, 0x79));
    }
    let staged = stage_medium(medium, true, &AtomicBool::new(false)).unwrap();
    assert!(staged.dib);
    let bytes = fs::read(&staged.path).unwrap();
    assert_eq!(bytes.len(), size);
    assert_eq!((bytes[0], bytes[size - 1]), (0x35, 0x79));

    let (cancelled_medium, _, _) = alloc_medium();
    assert_eq!(
        stage_medium(cancelled_medium, true, &AtomicBool::new(true))
            .err()
            .as_deref(),
        Some("Drop cancelled")
    );
}

#[test]
fn staging_a_memory_stream_copies_the_tail_and_honors_cancellation() {
    let _apartment = ScopedComInit::init_mta().unwrap();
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

#[test]
fn cancel_aware_copy_enforces_limit_and_stops_mid_stream() {
    let payload = vec![0x42u8; STREAM_CHUNK_BYTES + 123];
    let mut out = Vec::new();
    let copied = copy_with_limit_and_cancel(
        &mut Cursor::new(&payload),
        &mut out,
        payload.len(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(copied, payload.len());
    assert_eq!(out, payload);

    let mut overflow_out = Vec::new();
    assert_eq!(
        copy_with_limit_and_cancel(
            &mut Cursor::new(&payload),
            &mut overflow_out,
            payload.len() - 1,
            &AtomicBool::new(false),
        )
        .err()
        .as_deref(),
        Some("Dropped image exceeds the size limit")
    );

    struct CancelAfterFirstChunk<'a> {
        reads: usize,
        cancelled: &'a AtomicBool,
    }
    impl Read for CancelAfterFirstChunk<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            if self.reads == 1 {
                buf.fill(0x21);
                self.cancelled.store(true, Ordering::SeqCst);
                return Ok(buf.len());
            }
            Ok(1)
        }
    }

    let cancelled = AtomicBool::new(false);
    let mut reader = CancelAfterFirstChunk {
        reads: 0,
        cancelled: &cancelled,
    };
    let mut cancelled_out = Vec::new();
    assert_eq!(
        copy_with_limit_and_cancel(
            &mut reader,
            &mut cancelled_out,
            STREAM_CHUNK_BYTES * 4,
            &cancelled,
        )
        .err()
        .as_deref(),
        Some("Drop cancelled")
    );
    assert_eq!(reader.reads, 1);
}

#[test]
fn data_uri_staging_enforces_size_limit_and_encoding_checks() {
    let raw = b"hello world!";
    let encoded = crate::utils::base64_encode(raw);
    let uri = format!("data:image/png;base64,{encoded}");

    let staged = stage_data_uri_with_limit(&uri, raw.len(), &AtomicBool::new(false)).unwrap();
    assert_eq!(fs::read(&staged.path).unwrap(), raw);

    assert_eq!(
        stage_data_uri_with_limit(&uri, raw.len() - 1, &AtomicBool::new(false))
            .err()
            .as_deref(),
        Some("Dropped image exceeds the size limit")
    );
    assert_eq!(
        stage_data_uri_with_limit("data:image/png;utf8,abc", 64, &AtomicBool::new(false))
            .err()
            .as_deref(),
        Some("Inline image encoding is not supported")
    );
    assert_eq!(
        stage_data_uri_with_limit("data:image/png", 64, &AtomicBool::new(false))
            .err()
            .as_deref(),
        Some("Invalid inline image")
    );
    assert_eq!(
        stage_data_uri_with_limit(&uri, raw.len(), &AtomicBool::new(true))
            .err()
            .as_deref(),
        Some("Drop cancelled")
    );
}

#[test]
fn abandoned_capture_cleanup_filters_prefix_suffix_pid_and_liveness() {
    assert_eq!(parse_abandoned_capture_pid("quivit-drop-42-id.bin"), Some(42));
    assert_eq!(parse_abandoned_capture_pid("quivit-drop-42-id.png"), Some(42));
    assert_eq!(parse_abandoned_capture_pid("quivit-drop-42-id.svg"), Some(42));
    assert_eq!(parse_abandoned_capture_pid("quivit-drop-42-id.txt"), None);
    assert_eq!(parse_abandoned_capture_pid("other-42-id.bin"), None);
    assert_eq!(parse_abandoned_capture_pid("quivit-drop-abc-id.bin"), None);

    let dir = TempDir::new();
    let root = dir.path();
    for file in [
        "quivit-drop-100-a.bin",
        "quivit-drop-100-a.png",
        "quivit-drop-100-a.svg",
        "quivit-drop-100-a.txt",
        "quivit-drop-200-live.bin",
        "quivit-drop-300-self.bin",
        "unrelated.bin",
    ] {
        fs::write(root.join(file), b"x").unwrap();
    }
    fs::create_dir(root.join("quivit-drop-100-dir.bin")).unwrap();

    cleanup_abandoned_captures_in(root, 300, |pid| pid == 200);

    assert!(!root.join("quivit-drop-100-a.bin").exists());
    assert!(!root.join("quivit-drop-100-a.png").exists());
    assert!(!root.join("quivit-drop-100-a.svg").exists());
    assert!(root.join("quivit-drop-100-a.txt").exists());
    assert!(root.join("quivit-drop-200-live.bin").exists());
    assert!(root.join("quivit-drop-300-self.bin").exists());
    assert!(root.join("unrelated.bin").exists());
    assert!(root.join("quivit-drop-100-dir.bin").is_dir());
}

#[test]
fn drop_commands_enforce_workspace_labels_and_retry_only_retryable_publish_errors() {
    assert!(crate::commands::drop::ensure_workspace_label("main").is_ok());
    assert!(crate::commands::drop::ensure_workspace_label("workspace-file-list").is_ok());
    for non_workspace in ["options", "metadata", "other"] {
        assert_eq!(
            crate::commands::drop::ensure_workspace_label(non_workspace)
                .err()
                .as_deref(),
            Some("Only workspace windows accept drops")
        );
    }

    let mut attempts = 0usize;
    let ok = crate::commands::drop::publish_with_retry(Duration::ZERO, || {
        attempts += 1;
        Ok::<_, CapturePublishError>("published.png".to_string())
    })
    .unwrap();
    assert_eq!(ok, "published.png");
    assert_eq!(attempts, 1);

    let mut attempts = 0usize;
    let recovered = crate::commands::drop::publish_with_retry(Duration::ZERO, || {
        attempts += 1;
        if attempts == 1 {
            Err(CapturePublishError::Retryable("busy".into()))
        } else {
            Ok("recovered.png".to_string())
        }
    })
    .unwrap();
    assert_eq!(recovered, "recovered.png");
    assert_eq!(attempts, 2);

    let mut attempts = 0usize;
    let exhausted = crate::commands::drop::publish_with_retry(Duration::ZERO, || {
        attempts += 1;
        Err::<String, _>(CapturePublishError::Retryable(format!("busy-{attempts}")))
    })
    .unwrap_err();
    assert_eq!(exhausted, "busy-2");
    assert_eq!(attempts, 2);

    let mut attempts = 0usize;
    let fatal = crate::commands::drop::publish_with_retry(Duration::ZERO, || {
        attempts += 1;
        Err::<String, _>(CapturePublishError::Failed("conflict".into()))
    })
    .unwrap_err();
    assert_eq!(fatal, "conflict");
    assert_eq!(attempts, 1);
}

#[test]
fn medium_hglobal_rejects_non_hglobal_and_invalid_handles() {
    let _apartment = ScopedComInit::init_mta().unwrap();

    let null_tymed = Medium(STGMEDIUM {
        tymed: TYMED_NULL.0 as u32,
        ..Default::default()
    });
    assert!(null_tymed.hglobal().is_none());

    let stream = unsafe { SHCreateMemStream(Some(b"abc")) }.unwrap();
    let stream_medium = Medium(STGMEDIUM {
        tymed: TYMED_ISTREAM.0 as u32,
        u: STGMEDIUM_0 {
            pstm: std::mem::ManuallyDrop::new(Some(stream)),
        },
        ..Default::default()
    });
    assert!(stream_medium.hglobal().is_none());

    let invalid_hglobal = Medium(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 {
            hGlobal: HGLOBAL::default(),
        },
        ..Default::default()
    });
    assert!(invalid_hglobal.hglobal().is_none());

    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 16) }.unwrap();
    let valid_hglobal = Medium(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: handle },
        ..Default::default()
    });
    assert_eq!(valid_hglobal.hglobal(), Some(handle));
}

#[test]
fn worker_exit_guard_clears_worker_state_on_unwind_and_skips_when_disarmed() {
    let sync = Arc::new(RegistrySync::new());
    let item = pending("panicking", None);
    let cancelled = item.cancelled.clone();
    {
        let mut state = sync.lock();
        state.worker_running = true;
        state.pending = Some(item);
    }

    let waiter_sync = sync.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let mut state = waiter_sync.lock();
        let _ = ready_tx.send(());
        while state.worker_running {
            state = waiter_sync.wait(state);
        }
    });
    ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();

    let panic_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = WorkerExitGuard::new(&sync, "panicking".into());
        panic!("simulated worker panic");
    }));
    assert!(panic_result.is_err());
    waiter.join().unwrap();

    let state = sync.lock();
    assert!(!state.worker_running);
    assert!(state.pending.is_none());
    assert!(cancelled.load(Ordering::SeqCst));
    drop(state);

    {
        let mut state = sync.lock();
        state.worker_running = true;
        state.pending = Some(pending("next", None));
    }
    let mut guard = WorkerExitGuard::new(&sync, "next".into());
    guard.disarm();
    drop(guard);

    let state = sync.lock();
    assert!(state.worker_running);
    assert_eq!(state.pending.as_ref().map(|p| p.id.as_str()), Some("next"));
}
