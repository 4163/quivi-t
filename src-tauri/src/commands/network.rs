use crate::network::{DownloadCancelFlag, TileDescramble};
use std::collections::HashMap;
use tauri::{Emitter, Manager};

#[tauri::command(async)]
pub fn fetch_text(
    url: String,
    headers: Option<HashMap<String, String>>,
) -> Result<String, String> {
    crate::network::fetch_text(&url, headers.as_ref())
}

#[tauri::command(async)]
pub fn fetch_bytes(
    url: String,
    headers: Option<HashMap<String, String>>,
) -> Result<String, String> {
    crate::network::fetch_bytes(&url, headers.as_ref())
}

#[tauri::command(async)]
pub fn fetch_extractor_text(relative_path: String) -> Result<String, String> {
    crate::network::fetch_extractor_text(&relative_path)
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn download_to_file(
    app: tauri::AppHandle,
    url: String,
    dest_path: String,
    request_id: Option<String>,
    queue_generation: Option<u64>,
    threshold_percent: Option<u8>,
    headers: Option<HashMap<String, String>>,
    xor_key: Option<String>,
    descramble: Option<TileDescramble>,
    cancel_scope: Option<String>,
) -> Result<(), String> {
    let cancel_token = app
        .state::<DownloadCancelFlag>()
        .token(cancel_scope.as_deref());
    crate::network::download_to_file(
        &url,
        &dest_path,
        request_id.as_deref(),
        queue_generation,
        threshold_percent,
        headers.as_ref(),
        xor_key.as_deref(),
        descramble.as_ref(),
        &cancel_token,
        |event| {
            let _ = app.emit("quivit-download-threshold", event);
        },
    )
}

#[tauri::command]
pub fn cancel_download(app: tauri::AppHandle, cancel_scope: Option<String>) {
    let flag = app.state::<DownloadCancelFlag>();
    match cancel_scope.as_deref() {
        Some(scope) => flag.cancel_scope(scope),
        None => flag.cancel_all(),
    }
}

#[tauri::command(async)]
pub fn verify_image_magic(path: String, expected_ext: String) -> Result<(), String> {
    crate::network::verify_image_magic(&path, &expected_ext)
}
