use crate::config::{self, AppConfig};
use crate::models::LibraryMoveResult;
use tauri::{AppHandle, Emitter, Manager};

#[tauri::command]
pub fn get_library_dir() -> Result<String, String> {
    let dir = config::configured_library_dir()?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create library directory: {e}"))?;
    Ok(config::display_path(&dir))
}

#[tauri::command]
pub fn get_default_library_dir() -> Result<String, String> {
    Ok(config::display_path(&config::default_library_dir()?))
}

#[tauri::command]
pub fn library_move_in_progress() -> Result<bool, String> {
    crate::library::library_move_in_progress()
}

#[tauri::command(async)]
pub async fn move_library(
    app_handle: AppHandle,
    config: AppConfig,
    destination: String,
) -> Result<LibraryMoveResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let roaming_dir = crate::commands::config::roaming_dir_path(&app_handle);
        crate::library::move_library(
            &roaming_dir,
            config,
            destination,
            crate::commands::watchers::validate_library_watch_path,
            || {
                app_handle
                    .state::<crate::network::DownloadCancelFlag>()
                    .cancel_all();
            },
            || crate::commands::watchers::rebind_library_watcher(app_handle.clone()),
            |old_path, library_path| {
                let _ = app_handle.emit(
                    "library-relocated",
                    serde_json::json!({
                        "oldPath": old_path,
                        "libraryPath": library_path,
                    }),
                );
            },
        )
    })
    .await
    .map_err(|err| format!("Library relocation worker failed: {err}"))?
}
