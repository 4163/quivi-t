use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

use windows::Win32::System::Threading::GetCurrentThreadId;

const LOG_FILE_NAME: &str = "QuiviT-preview.log";
const LOG_ENV_VAR: &str = "QUIVIT_PREVIEW_LOG";
const MAX_LOG_BYTES: u64 = 1024 * 1024;

static LOG_LOCK: Mutex<()> = Mutex::new(());

fn is_trace_enabled(debug_build: bool, env_value: Option<&str>) -> bool {
    debug_build || env_value.is_some_and(|value| value.trim() == "1")
}

fn default_log_path() -> PathBuf {
    std::env::temp_dir().join(LOG_FILE_NAME)
}

fn format_log_line(event: &str) -> String {
    format!(
        "[{} pid={} tid={}] {}\n",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        std::process::id(),
        unsafe { GetCurrentThreadId() },
        event
    )
}

fn clamp_bytes_to_limit(bytes: &[u8], max_bytes: u64) -> &[u8] {
    let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    if bytes.len() <= limit {
        bytes
    } else {
        &bytes[..limit]
    }
}

fn append_capped(path: &Path, line: &str, max_bytes: u64) {
    if max_bytes == 0 {
        return;
    }
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let payload = clamp_bytes_to_limit(line.as_bytes(), max_bytes);
    let existing_len = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let needs_truncate = existing_len.saturating_add(payload.len() as u64) > max_bytes;

    let mut options = fs::OpenOptions::new();
    options.create(true);
    if needs_truncate {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    if let Ok(mut file) = options.open(path) {
        let _ = file.write_all(payload);
    }
}

fn log_event_to(
    path: &Path,
    event: &str,
    debug_build: bool,
    env_value: Option<&str>,
    max_bytes: u64,
) -> bool {
    if !is_trace_enabled(debug_build, env_value) {
        return false;
    }
    append_capped(path, &format_log_line(event), max_bytes);
    true
}

fn log_error_to(path: &Path, event: &str, max_bytes: u64) {
    append_capped(path, &format_log_line(event), max_bytes);
}

pub fn log_event(event: &str) {
    let env_value = std::env::var(LOG_ENV_VAR).ok();
    let _ = log_event_to(
        &default_log_path(),
        event,
        cfg!(debug_assertions),
        env_value.as_deref(),
        MAX_LOG_BYTES,
    );
}

pub fn log_error(event: &str) {
    log_error_to(&default_log_path(), event, MAX_LOG_BYTES);
}

#[cfg(test)]
#[path = "../../../tests/previews_log_tests.rs"]
mod tests;
