#[tauri::command(async)]
pub fn get_native_icon(
    path: String,
    ext_key: String,
    size: Option<String>,
) -> Result<Option<String>, String> {
    crate::platform::icons::get_cached_native_icon(&path, &ext_key, size.as_deref())
}

#[tauri::command]
pub fn invalidate_native_icon_cache() -> Result<(), String> {
    crate::platform::icons::clear_cached_native_icons()
}
