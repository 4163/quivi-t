use std::collections::{HashMap, HashSet};

use crate::archives::ArchiveCache;
use crate::models::{ArchiveReadResult, TempArchiveOrigin};

use super::{CandidateArchive, TempEngine};

fn normalize_subfolder(value: &str) -> String {
    value.replace('\\', "/").trim_matches('/').to_lowercase()
}

fn known_subfolders_conflict(left: &Option<String>, right: &Option<String>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => normalize_subfolder(left) != normalize_subfolder(right),
        _ => false,
    }
}

pub(super) fn filter_candidates_for_engine(
    engine: &TempEngine,
    candidates: Vec<CandidateArchive>,
) -> Vec<CandidateArchive> {
    match engine {
        TempEngine::WindowsExplorer {
            archive_filename, ..
        } => candidates
            .into_iter()
            .filter(|cand| {
                cand.path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(archive_filename))
            })
            .collect(),
        _ => candidates,
    }
}

pub(super) fn deduplicate_candidate_archives(
    engine: &TempEngine,
    candidates: Vec<CandidateArchive>,
) -> Vec<CandidateArchive> {
    // Live-window candidates carry known_subfolder (Some("") for root, Some("sub") for subfolder);
    // history candidates carry None. For 7-Zip/NanaZip, conflicting live windows for the same
    // archive cannot be disambiguated from the flat 7zO temp folder, so they fail closed.
    let mut deduped: Vec<CandidateArchive> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    let mut sevenzip_conflicts: HashSet<String> = HashSet::new();
    let is_sevenzip = matches!(engine, TempEngine::SevenZip { .. });

    for c in candidates {
        let key = c.path.to_string_lossy().to_lowercase();
        if let Some(&idx) = index_by_key.get(&key) {
            let existing = &mut deduped[idx];
            let has_sevenzip_conflict = is_sevenzip
                && known_subfolders_conflict(&existing.known_subfolder, &c.known_subfolder);
            if has_sevenzip_conflict {
                existing.known_subfolder = None;
                existing.subfolder_index = None;
                sevenzip_conflicts.insert(key);
                continue;
            }
            if is_sevenzip && sevenzip_conflicts.contains(&key) {
                continue;
            }

            let incoming_has_sub = c.known_subfolder.as_ref().is_some_and(|s| !s.is_empty());
            if incoming_has_sub {
                existing.known_subfolder = c.known_subfolder;
            } else if existing.known_subfolder.is_none() && c.known_subfolder.is_some() {
                existing.known_subfolder = c.known_subfolder;
            }
            if c.subfolder_index.is_some() {
                existing.subfolder_index = c.subfolder_index;
            }
        } else {
            let idx = deduped.len();
            index_by_key.insert(key, idx);
            deduped.push(c);
        }
    }

    // Put candidates with resolved subfolder context (including explicit root "") first.
    deduped.sort_by_key(|c| {
        if c.known_subfolder.is_some() || c.subfolder_index.is_some() {
            0
        } else {
            1
        }
    });
    deduped
}

pub(super) fn resolve_temp_origin_from_candidates(
    engine: &TempEngine,
    temp_file_size: u64,
    candidates: Vec<CandidateArchive>,
    cache: &mut ArchiveCache,
) -> Result<Option<TempArchiveOrigin>, String> {
    for candidate in candidates {
        if !candidate.path.is_file() {
            continue;
        }

        let cand_str = candidate.path.to_string_lossy().to_string();
        let Ok(archive_result) = cache.prepare_archive(&cand_str, None) else {
            continue;
        };

        if let Some(origin) =
            match_candidate_origin(&candidate, engine, temp_file_size, &archive_result)
        {
            return Ok(Some(origin));
        }
    }

    Ok(None)
}

pub(super) fn match_candidate_origin(
    candidate: &CandidateArchive,
    engine: &TempEngine,
    temp_file_size: u64,
    archive_result: &ArchiveReadResult,
) -> Option<TempArchiveOrigin> {
    let cand_str = candidate.path.to_string_lossy().to_string();
    match engine {
        TempEngine::WindowsExplorer { rel_entry, .. }
        | TempEngine::PeaZip { rel_entry }
        | TempEngine::WinZip { rel_entry } => {
            let norm_rel = rel_entry
                .replace('\\', "/")
                .trim_start_matches('/')
                .to_lowercase();

            for entry in &archive_result.files {
                if entry.is_dir {
                    continue;
                }
                let norm_entry = entry
                    .name
                    .replace('\\', "/")
                    .trim_start_matches('/')
                    .to_lowercase();

                if norm_entry == norm_rel && (temp_file_size == 0 || entry.size == temp_file_size) {
                    return Some(TempArchiveOrigin {
                        archive_path: cand_str,
                        entry_name: entry.name.clone(),
                    });
                }
            }
        }

        TempEngine::WinRar { filename, .. }
        | TempEngine::SevenZip { filename, .. }
        | TempEngine::Bandizip { filename } => {
            let target_lower = filename.to_lowercase();

            // 1. Resolve subfolder index if present (e.g. from Bandizip treeview).
            let mut resolved_subfolder = candidate.known_subfolder.clone();
            if resolved_subfolder.as_ref().is_none_or(|s| s.is_empty()) {
                if let Some(idx) = candidate.subfolder_index {
                    let mut dirs: Vec<String> = archive_result
                        .files
                        .iter()
                        .filter_map(|f| {
                            if f.is_dir {
                                Some(f.name.replace('\\', "/").trim_matches('/').to_string())
                            } else {
                                f.name
                                    .replace('\\', "/")
                                    .rsplit_once('/')
                                    .map(|(dir, _)| dir.trim_matches('/').to_string())
                            }
                        })
                        .collect();
                    dirs.sort();
                    dirs.dedup();
                    if let Some(dir_name) = dirs.get(idx) {
                        resolved_subfolder = Some(dir_name.clone());
                    }
                }
            }

            // 2. Match within an explicit discovered subfolder or root.
            if let Some(sub) = &resolved_subfolder {
                if sub.is_empty() {
                    for entry in &archive_result.files {
                        if entry.is_dir {
                            continue;
                        }
                        let norm = entry.name.replace('\\', "/");
                        let clean = norm.trim_start_matches('/').trim_start_matches("./");
                        if !clean.contains('/')
                            && clean.to_lowercase() == target_lower
                            && (temp_file_size == 0 || entry.size == temp_file_size)
                        {
                            return Some(TempArchiveOrigin {
                                archive_path: cand_str,
                                entry_name: entry.name.clone(),
                            });
                        }
                    }
                } else {
                    let norm_sub = sub.replace('\\', "/").trim_matches('/').to_lowercase();
                    let expected_path = format!("{norm_sub}/{target_lower}");
                    for entry in &archive_result.files {
                        if entry.is_dir {
                            continue;
                        }
                        let norm_entry = entry
                            .name
                            .replace('\\', "/")
                            .trim_start_matches('/')
                            .trim_start_matches("./")
                            .to_lowercase();

                        if norm_entry == expected_path
                            && (temp_file_size == 0 || entry.size == temp_file_size)
                        {
                            return Some(TempArchiveOrigin {
                                archive_path: cand_str,
                                entry_name: entry.name.clone(),
                            });
                        }
                    }
                }
            }

            // 3. Fall back to unique filename + size match.
            let mut matches = Vec::new();
            for entry in &archive_result.files {
                if entry.is_dir {
                    continue;
                }
                let norm = entry.name.replace('\\', "/");
                let clean = norm.trim_start_matches('/').trim_start_matches("./");
                let leaf = clean.rsplit('/').next().unwrap_or("").to_lowercase();

                if leaf == target_lower && (temp_file_size == 0 || entry.size == temp_file_size) {
                    matches.push(&entry.name);
                }
            }

            if matches.len() == 1 {
                return Some(TempArchiveOrigin {
                    archive_path: cand_str,
                    entry_name: matches[0].clone(),
                });
            }
        }
    }

    None
}
