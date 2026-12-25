mod discovery;
mod matcher;
mod parsers;

use std::path::PathBuf;
use std::sync::RwLock;

use crate::archives::ArchiveCache;
use crate::models::TempArchiveOrigin;

#[derive(Debug, Clone, PartialEq, Eq)]
enum TempEngine {
    WindowsExplorer {
        archive_filename: String,
        rel_entry: String,
    },
    PeaZip {
        rel_entry: String,
    },
    WinZip {
        rel_entry: String,
    },
    WinRar {
        pid: u32,
        filename: String,
    },
    SevenZip {
        filename: String,
        creator_pid_low12: Option<u16>,
    },
    Bandizip {
        filename: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidateArchive {
    path: PathBuf,
    known_subfolder: Option<String>,
    subfolder_index: Option<usize>,
}

impl CandidateArchive {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            known_subfolder: None,
            subfolder_index: None,
        }
    }

    fn with_subfolder(path: PathBuf, known_subfolder: Option<String>) -> Self {
        Self {
            path,
            known_subfolder,
            subfolder_index: None,
        }
    }
}

pub fn resolve_temp_origin(
    path: &str,
    cache: &RwLock<ArchiveCache>,
) -> Result<Option<TempArchiveOrigin>, String> {
    let Some((engine, temp_file_size, candidates)) = resolve_temp_request(path) else {
        return Ok(None);
    };

    resolve_candidates_with_lock(&engine, temp_file_size, candidates, cache)
}

fn resolve_candidates_with_lock(
    engine: &TempEngine,
    temp_file_size: u64,
    candidates: Vec<CandidateArchive>,
    cache: &RwLock<ArchiveCache>,
) -> Result<Option<TempArchiveOrigin>, String> {
    let candidates = matcher::filter_candidates_for_engine(engine, candidates);
    if candidates.is_empty() {
        return Ok(None);
    }

    let mut guard = cache.write().map_err(|e| e.to_string())?;
    matcher::resolve_temp_origin_from_candidates(engine, temp_file_size, candidates, &mut guard)
}

fn resolve_temp_request(path: &str) -> Option<(TempEngine, u64, Vec<CandidateArchive>)> {
    let path_buf = PathBuf::from(path);
    let engine = parsers::parse_temp_engine(&path_buf)?;
    let temp_file_size = std::fs::metadata(&path_buf).map(|m| m.len()).unwrap_or(0);
    let candidates = discovery::collect_candidates(&engine);
    Some((engine, temp_file_size, candidates))
}

#[cfg(test)]
fn resolve_temp_origin_with_cache(
    path: &str,
    cache: &mut ArchiveCache,
) -> Result<Option<TempArchiveOrigin>, String> {
    let Some((engine, temp_file_size, candidates)) = resolve_temp_request(path) else {
        return Ok(None);
    };
    let candidates = matcher::filter_candidates_for_engine(&engine, candidates);
    if candidates.is_empty() {
        return Ok(None);
    }

    matcher::resolve_temp_origin_from_candidates(&engine, temp_file_size, candidates, cache)
}

#[cfg(test)]
use discovery::{
    engine_enumerates_windows, inspect_windows_for_engine, scan_folder_archives,
    select_sevenzip_live_candidates, WindowInfo,
};
#[cfg(test)]
use matcher::{deduplicate_candidate_archives, filter_candidates_for_engine, match_candidate_origin};
#[cfg(test)]
use parsers::{
    is_supported_archive, parse_7z_folder_history, parse_7z_window_title,
    parse_bandizip_archive_name, parse_bandizip_window_title, parse_peazip_window_title,
    parse_temp_engine, parse_winrar_address_text, parse_winrar_path_and_subfolder,
    parse_winrar_window_title, sevenzip_creator_pid_low12,
};

#[cfg(test)]
#[path = "../../tests/temp_archive_tests.rs"]
mod tests;
