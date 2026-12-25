use super::*;
use std::fs;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unique_dir(name: &str) -> TempDir {
    let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "quivit-previews-test-{}-{}-{}-{}",
        name,
        std::process::id(),
        seq,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    TempDir(dir)
}

fn write_source(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn test_sha256_known_vector() {
    assert_eq!(
        compute_sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn test_resolve_is_global_bin() {
    let host = resolve_previews_host_path();
    let text = host.to_string_lossy().replace('/', "\\");
    assert!(text.ends_with(r"QuiviT\bin\quivit-previews.exe"), "{text}");
}

#[test]
fn test_missing_sidecar_stages() {
    let dir = unique_dir("missing");
    let source = write_source(&dir, "src.exe", b"helper-bytes-v1");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    let out = ensure_previews_host_from(&source, &host, 1, false).unwrap();
    assert_eq!(out, host);
    assert!(host.exists());
    let sidecar = read_sidecar(&sidecar_path_for(&host)).unwrap();
    assert_eq!(sidecar.preview_version, 1);
    assert_eq!(sidecar.profile, "release");
    assert_eq!(sidecar.sha256, compute_sha256_hex(b"helper-bytes-v1"));
}

#[test]
fn test_corrupt_staged_bytes_repair() {
    let dir = unique_dir("corrupt");
    let source = write_source(&dir, "src.exe", b"good-bytes");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    ensure_previews_host_from(&source, &host, 1, false).unwrap();
    fs::write(&host, b"tampered").unwrap();
    ensure_previews_host_from(&source, &host, 1, false).unwrap();
    assert_eq!(fs::read(&host).unwrap(), b"good-bytes");
}

#[test]
fn test_staged_debug_overwritten_by_release() {
    let dir = unique_dir("debug-staged");
    let release_src = write_source(&dir, "release.exe", b"release-bytes");
    let debug_src = write_source(&dir, "debug.exe", b"debug-bytes");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    ensure_previews_host_from(&debug_src, &host, 1, true).unwrap();
    assert_eq!(fs::read(&host).unwrap(), b"debug-bytes");
    ensure_previews_host_from(&release_src, &host, 1, false).unwrap();
    assert_eq!(fs::read(&host).unwrap(), b"release-bytes");
    let sidecar = read_sidecar(&sidecar_path_for(&host)).unwrap();
    assert_eq!(sidecar.profile, "release");
}

#[test]
fn test_equal_healthy_release_keeps_bytes() {
    let dir = unique_dir("equal");
    let staged_src = write_source(&dir, "staged.exe", b"staged-bytes");
    let other_src = write_source(&dir, "other.exe", b"other-bytes-same-version");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    ensure_previews_host_from(&staged_src, &host, 1, false).unwrap();
    let before = fs::read(&host).unwrap();
    ensure_previews_host_from(&other_src, &host, 1, false).unwrap();
    assert_eq!(fs::read(&host).unwrap(), before);
}

#[test]
fn test_greater_staged_version_keeps_bytes() {
    let dir = unique_dir("greater");
    let new_src = write_source(&dir, "new.exe", b"new-bytes");
    let old_src = write_source(&dir, "old.exe", b"old-bytes");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    ensure_previews_host_from(&new_src, &host, 2, false).unwrap();
    ensure_previews_host_from(&old_src, &host, 1, false).unwrap();
    assert_eq!(fs::read(&host).unwrap(), b"new-bytes");
    let sidecar = read_sidecar(&sidecar_path_for(&host)).unwrap();
    assert_eq!(sidecar.preview_version, 2);
}

#[test]
fn test_lower_staged_version_overwrites() {
    let dir = unique_dir("lower");
    let old_src = write_source(&dir, "old.exe", b"old-bytes");
    let new_src = write_source(&dir, "new.exe", b"new-bytes");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    ensure_previews_host_from(&old_src, &host, 1, false).unwrap();
    ensure_previews_host_from(&new_src, &host, 2, false).unwrap();
    assert_eq!(fs::read(&host).unwrap(), b"new-bytes");
}

#[test]
fn test_debug_always_overwrites() {
    let dir = unique_dir("debug-always");
    let first = write_source(&dir, "a.exe", b"first");
    let second = write_source(&dir, "b.exe", b"second");
    let host = dir.join("bin").join(PREVIEWS_BIN_NAME);
    ensure_previews_host_from(&first, &host, 1, true).unwrap();
    ensure_previews_host_from(&second, &host, 1, true).unwrap();
    assert_eq!(fs::read(&host).unwrap(), b"second");
}

#[test]
fn test_locked_helper_reports_retry() {
    let dir = unique_dir("locked");
    let source = write_source(&dir, "src.exe", b"bytes");
    let host_dir = dir.join("bin");
    fs::create_dir_all(&host_dir).unwrap();
    let host = host_dir.join(PREVIEWS_BIN_NAME);
    fs::create_dir_all(&host).unwrap();
    let error = ensure_previews_host_from(&source, &host, 1, false).unwrap_err();
    assert!(error.contains("preview pane"), "{error}");
}

#[test]
fn test_stale_points_elsewhere() {
    let host = PathBuf::from(r"C:\Users\me\AppData\Local\QuiviT\bin\quivit-previews.exe");
    let expected = expected_command_for(&host);
    assert!(!is_stale_registration(None, &host));
    assert!(!is_stale_registration(Some(&expected), &host));
    assert!(is_stale_registration(
        Some(r#""C:\other\QuiviT.exe" --previews-pane"#),
        &host
    ));
    assert!(is_stale_registration(
        Some(&format!(
            r#""{}" --preview-handler"#,
            host.to_string_lossy()
        )),
        &host
    ));
}

#[test]
fn test_decide_matrix() {
    let release_v1 = PreviewsSidecar {
        preview_version: 1,
        profile: "release".into(),
        sha256: "x".into(),
        app_path: None,
        proxy_sha256: None,
    };
    assert_eq!(decide_host_action(None, false, 1, false), HostAction::Stage);
    assert_eq!(
        decide_host_action(Some(&release_v1), false, 1, false),
        HostAction::Stage
    );
    let debug = PreviewsSidecar {
        preview_version: 1,
        profile: "debug".into(),
        sha256: "x".into(),
        app_path: None,
        proxy_sha256: None,
    };
    assert_eq!(
        decide_host_action(Some(&debug), true, 1, false),
        HostAction::Stage
    );
    let old = PreviewsSidecar {
        preview_version: 1,
        profile: "release".into(),
        sha256: "x".into(),
        app_path: None,
        proxy_sha256: None,
    };
    assert_eq!(
        decide_host_action(Some(&old), true, 2, false),
        HostAction::Stage
    );
    assert_eq!(
        decide_host_action(Some(&release_v1), true, 1, false),
        HostAction::Keep
    );
    let newer = PreviewsSidecar {
        preview_version: 3,
        profile: "release".into(),
        sha256: "x".into(),
        app_path: None,
        proxy_sha256: None,
    };
    assert_eq!(
        decide_host_action(Some(&newer), true, 1, false),
        HostAction::Keep
    );
    assert_eq!(
        decide_host_action(Some(&release_v1), true, 1, true),
        HostAction::Stage
    );
}

#[test]
fn test_locked_retry_exact_prefix() {
    let prefix = "Close the preview pane and Explorer windows, then retry:";
    let msg = locked_retry_message("os error 32");
    assert!(msg.starts_with(prefix), "{msg}");
    assert!(msg.contains("os error 32"), "{msg}");

    let dir = unique_dir("locked-prefix");
    let source = write_source(&dir, "src.exe", b"bytes");
    let host_dir = dir.join("bin");
    fs::create_dir_all(&host_dir).unwrap();
    let host = host_dir.join(PREVIEWS_BIN_NAME);
    fs::create_dir_all(&host).unwrap();
    let error = ensure_previews_host_from(&source, &host, 1, false).unwrap_err();
    assert!(error.starts_with(prefix), "{error}");
}

#[test]
fn test_stage_proxy_stages_skips_matching_hash_and_repairs() {
    let dir = unique_dir("stage-proxy");
    let host_dir = dir.join("bin");
    fs::create_dir_all(&host_dir).unwrap();
    let host = host_dir.join(PREVIEWS_BIN_NAME);
    let proxy = proxy_path_for(&host);

    let first_hash = stage_proxy(&host).unwrap();
    #[cfg(windows)]
    {
        let hash = first_hash.expect("windows proxy hash");
        assert!(proxy.exists());
        assert_eq!(compute_sha256_hex(&fs::read(&proxy).unwrap()), hash);

        let healthy = PreviewsSidecar {
            preview_version: 1,
            profile: "release".into(),
            sha256: "unused".into(),
            app_path: None,
            proxy_sha256: Some(hash.clone()),
        };
        assert!(proxy_is_healthy(&host, &healthy));

        let missing_hash = PreviewsSidecar {
            proxy_sha256: None,
            ..healthy.clone()
        };
        assert!(!proxy_is_healthy(&host, &missing_hash));

        let wrong_hash = PreviewsSidecar {
            proxy_sha256: Some("0000".into()),
            ..healthy.clone()
        };
        assert!(!proxy_is_healthy(&host, &wrong_hash));

        // Blocking the temp path proves a matching proxy skips rewrite before touching .tmp.
        let proxy_tmp = tmp_for(&proxy);
        fs::create_dir_all(&proxy_tmp).unwrap();
        let skipped = stage_proxy(&host).unwrap();
        assert_eq!(skipped.as_deref(), Some(hash.as_str()));
        fs::remove_dir_all(&proxy_tmp).unwrap();

        fs::write(&proxy, b"corrupt-proxy").unwrap();
        assert!(!proxy_is_healthy(&host, &healthy));
        let repaired = stage_proxy(&host).unwrap();
        assert_eq!(repaired.as_deref(), Some(hash.as_str()));
        assert!(proxy_is_healthy(&host, &healthy));
    }
    #[cfg(not(windows))]
    {
        assert!(first_hash.is_none());
        let _ = proxy;
    }
}

#[test]
fn test_read_sidecar_handles_missing_malformed_and_valid() {
    let dir = unique_dir("sidecar");
    let missing = dir.join("missing.version");
    assert!(read_sidecar(&missing).is_none());

    let empty = dir.join("empty.version");
    fs::write(&empty, "").unwrap();
    assert!(read_sidecar(&empty).is_none());

    let bad_json = dir.join("bad.version");
    fs::write(&bad_json, "{not-json").unwrap();
    assert!(read_sidecar(&bad_json).is_none());

    let partial = dir.join("partial.version");
    fs::write(&partial, r#"{"preview_version":1}"#).unwrap();
    assert!(read_sidecar(&partial).is_none());

    let minimal = dir.join("minimal.version");
    fs::write(
        &minimal,
        r#"{"preview_version":7,"profile":"release","sha256":"abc"}"#,
    )
    .unwrap();
    assert_eq!(
        read_sidecar(&minimal),
        Some(PreviewsSidecar {
            preview_version: 7,
            profile: "release".into(),
            sha256: "abc".into(),
            app_path: None,
            proxy_sha256: None,
        })
    );

    let full = dir.join("full.version");
    let expected = PreviewsSidecar {
        preview_version: 13,
        profile: "debug".into(),
        sha256: "deadbeef".into(),
        app_path: Some(r"C:\QuiviT.exe".into()),
        proxy_sha256: Some("cafebabe".into()),
    };
    write_sidecar_atomic(&full, &expected).unwrap();
    assert_eq!(read_sidecar(&full), Some(expected));
}

#[test]
fn test_empty_host_path_and_same_file() {
    let dir = unique_dir("edge-paths");
    let source = write_source(&dir, "self.exe", b"bytes");
    let err = ensure_previews_host_from(&source, Path::new(""), 1, false).unwrap_err();
    assert_eq!(
        err,
        "Preview helper folder is unavailable (LOCALAPPDATA not set)."
    );

    let out = ensure_previews_host_from(&source, &source, 1, false).unwrap();
    assert_eq!(out, source);
    assert!(!sidecar_path_for(&source).exists());
}

#[test]
fn test_streaming_file_hash_matches_in_memory_hash_across_chunks() {
    let dir = unique_dir("streaming-hash");
    let mut payload = vec![0x5au8; HASH_BUFFER_BYTES * 2 + 123];
    for (idx, byte) in payload.iter_mut().enumerate() {
        *byte = (idx % 251) as u8;
    }
    let path = write_source(&dir, "large.bin", &payload);
    assert_eq!(
        compute_file_sha256_hex(&path).unwrap(),
        compute_sha256_hex(&payload)
    );
}

#[test]
fn test_stage_copy_skips_matching_exe_and_cleans_tmp_on_rename_failure() {
    let dir = unique_dir("stage-copy-skip");
    let source = write_source(&dir, "src.exe", b"identical-exe-bytes");
    let host_dir = dir.join("bin");
    fs::create_dir_all(&host_dir).unwrap();
    let host = host_dir.join(PREVIEWS_BIN_NAME);
    fs::write(&host, b"identical-exe-bytes").unwrap();

    // Blocking .tmp proves matching SHA-256 skips rewriting host_path completely.
    let tmp = tmp_for(&host);
    fs::create_dir_all(&tmp).unwrap();
    let hash = stage_copy(&source, &host).unwrap();
    assert_eq!(hash, compute_sha256_hex(b"identical-exe-bytes"));
    fs::remove_dir_all(&tmp).unwrap();

    // Replacing host with a directory forces rename failure and verifies .tmp cleanup.
    fs::remove_file(&host).unwrap();
    fs::create_dir_all(&host).unwrap();
    let err = stage_copy(&source, &host).unwrap_err();
    assert!(
        err.starts_with("Close the preview pane and Explorer windows, then retry:"),
        "{err}"
    );
    assert!(!tmp.exists(), "expected {} to be removed on rename failure", tmp.display());
}

#[test]
fn test_write_bytes_atomic_cleans_tmp_on_rename_failure() {
    let dir = unique_dir("atomic-cleanup");
    let target = dir.join("blocked-target");
    fs::create_dir_all(&target).unwrap();
    let tmp = tmp_for(&target);
    let err = write_bytes_atomic(&target, b"payload").unwrap_err();
    assert!(
        err.starts_with("Close the preview pane and Explorer windows, then retry:"),
        "{err}"
    );
    assert!(!tmp.exists(), "expected {} to be removed on rename failure", tmp.display());
}
