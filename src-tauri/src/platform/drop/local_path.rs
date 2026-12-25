use std::path::Path;

pub(crate) fn parse_local_path(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = trimmed.trim_matches('"').trim_matches('\'');
    if let Ok(url) = tauri::Url::parse(unquoted) {
        if url.scheme().eq_ignore_ascii_case("file") {
            if let Ok(path) = url.to_file_path() {
                return Some(path.to_string_lossy().into_owned());
            }
            let host = url.host_str().unwrap_or("");
            let decoded = crate::utils::url_decode(url.path());
            let clean = decoded.strip_prefix('/').unwrap_or(&decoded);
            if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
                return Some(clean.replace('/', "\\"));
            }
            return Some(format!(r"\\{}\{}", host, clean.replace('/', "\\")));
        }
    }
    if let Some(rest) = unquoted.strip_prefix("file:") {
        let clean = rest.trim_start_matches('/');
        let decoded = crate::utils::url_decode(clean);
        let path = Path::new(&decoded);
        if path.is_absolute() {
            return Some(decoded.replace('/', "\\"));
        }
    }
    let path = Path::new(unquoted);
    if path.is_absolute() || unquoted.starts_with(r"\\") {
        return Some(unquoted.to_string());
    }
    None
}
