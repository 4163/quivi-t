use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "quivit-preview-log-test-{name}-{}-{id}",
            std::process::id()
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
fn release_build_without_env_skips_log_event_writes() {
    let dir = TempDir::new("release-gated");
    let log_path = dir.path().join("preview.log");

    assert!(!is_trace_enabled(false, None));
    assert!(!is_trace_enabled(false, Some("0")));
    assert!(!is_trace_enabled(false, Some("")));
    assert!(is_trace_enabled(false, Some("1")));
    assert!(is_trace_enabled(false, Some(" 1 ")));
    assert!(is_trace_enabled(true, None));

    assert!(!log_event_to(&log_path, "trace ignored", false, None, MAX_LOG_BYTES));
    assert!(!log_path.exists());

    assert!(log_event_to(
        &log_path,
        "trace enabled via env",
        false,
        Some("1"),
        MAX_LOG_BYTES
    ));
    let content = fs::read_to_string(&log_path).unwrap();
    assert!(content.contains("trace enabled via env"));
}

#[test]
fn log_error_always_writes_and_enforces_size_cap() {
    assert_eq!(MAX_LOG_BYTES, 1024 * 1024);

    let dir = TempDir::new("cap");
    let log_path = dir.path().join("preview.log");
    let cap: u64 = 256;

    for i in 0..20 {
        log_error_to(&log_path, &format!("failure entry number {i:02} with payload"), cap);
        let len = fs::metadata(&log_path).unwrap().len();
        assert!(
            len <= cap,
            "log file exceeded cap ({len} > {cap}) after iteration {i}"
        );
    }

    let final_text = fs::read_to_string(&log_path).unwrap();
    assert!(final_text.contains("failure entry number 19"));
}
