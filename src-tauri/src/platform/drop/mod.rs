mod local_path;
mod ole_receive;
mod registry;
mod target;

use crate::models::DropEvent;
use tauri::Emitter;

pub(crate) use local_path::parse_local_path;
pub use registry::{claim, describe, enable, release, Capture, CaptureLease};
pub use target::{install, shutdown, uninstall};

pub(super) fn emit(
    app: &tauri::AppHandle,
    phase: &'static str,
    id: Option<String>,
    message: Option<String>,
) {
    let _ = app.emit_to(
        "main",
        "quivit-drop",
        DropEvent {
            phase,
            drop_id: id,
            message,
        },
    );
}

#[cfg(test)]
#[path = "../../tests/drop_tests.rs"]
mod drop_tests;
