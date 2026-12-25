use std::path::{Path, PathBuf};

use super::{CandidateArchive, TempEngine};

pub(super) fn is_supported_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(crate::formats::is_archive_ext)
}

fn has_archive_extension(segment: &str) -> bool {
    let Some((stem, ext)) = segment.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && crate::formats::is_archive_ext(ext)
}

/// Splits a path-like string at the first path segment with a supported archive
/// extension, returning `(archive_path, trailing_remainder)` without allocating.
fn split_archive_path(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut seg_start = 0;

    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\\' || b == b'/' {
            let seg = &text[seg_start..i];
            if has_archive_extension(seg) {
                return Some((&text[..i], &text[i + 1..]));
            }
            seg_start = i + 1;
        }
    }

    let last = &text[seg_start..];
    if has_archive_extension(last) {
        return Some((text, ""));
    }

    None
}

/// Parses the relative path within the temp directory to determine the archiver engine.
pub(super) fn parse_temp_engine(path: &Path) -> Option<TempEngine> {
    let temp_dir = std::env::temp_dir();
    let rel = path.strip_prefix(&temp_dir).ok()?;
    parse_temp_engine_relative(rel)
}

fn parse_temp_engine_relative(rel: &Path) -> Option<TempEngine> {
    let comps: Vec<&str> = rel.iter().filter_map(|c| c.to_str()).collect();
    if comps.len() < 2 {
        return None;
    }

    let c0 = comps[0];
    let leaf_file = *comps.last()?;

    // 1. PeaZip: peazip-tmp/.ptmp<6b64>/<rel_path>
    if c0.eq_ignore_ascii_case("peazip-tmp") && comps.len() >= 3 && comps[1].starts_with(".ptmp") {
        let rel_entry = comps[2..].join("/");
        return Some(TempEngine::PeaZip { rel_entry });
    }

    // 2. Windows Explorer: <36-char UUID>_<archive_filename>.<3hex>/<rel_path>
    if c0.len() >= 42 && c0.as_bytes()[36] == b'_' && c0.as_bytes()[c0.len() - 4] == b'.' {
        let uuid_part = &c0[..36];
        let suffix_hex = &c0[c0.len() - 3..];
        if uuid_part.contains('-') && suffix_hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let archive_filename = c0[37..c0.len() - 4].to_string();
            if archive_filename.contains('.') {
                let rel_entry = comps[1..].join("/");
                return Some(TempEngine::WindowsExplorer {
                    archive_filename,
                    rel_entry,
                });
            }
        }
    }

    // Legacy Explorer: Temp<digits>_<archive_filename>
    if let Some(rest) = c0.strip_prefix("Temp") {
        if let Some((num_part, archive_name)) = rest.split_once('_') {
            if num_part.chars().all(|c| c.is_ascii_digit()) && archive_name.contains('.') {
                let rel_entry = comps[1..].join("/");
                return Some(TempEngine::WindowsExplorer {
                    archive_filename: archive_name.to_string(),
                    rel_entry,
                });
            }
        }
    }

    // 3. WinZip: wz<3-5 hex>/<rel_path>
    if (c0.starts_with("wz") || c0.starts_with("WZ"))
        && (5..=8).contains(&c0.len())
        && c0[2..].chars().all(|c| c.is_ascii_hexdigit())
    {
        let rel_entry = comps[1..].join("/");
        return Some(TempEngine::WinZip { rel_entry });
    }

    // 4. WinRAR: Rar$DIa<PID>.<rand>.rartemp/<leaf> or Rar$DRa...
    if c0.starts_with("Rar$DIa") || c0.starts_with("Rar$DRa") || c0.ends_with(".rartemp") {
        return Some(TempEngine::WinRar {
            pid: parse_winrar_pid(c0),
            filename: leaf_file.to_string(),
        });
    }

    // 5. 7-Zip and NanaZip: 7zO<hex>/<leaf> or 7zE<hex>/<leaf>
    if (c0.starts_with("7zO")
        || c0.starts_with("7zE")
        || c0.starts_with("7zo")
        || c0.starts_with("7ze"))
        && c0.len() >= 4
        && c0[3..].chars().all(|c| c.is_ascii_hexdigit())
    {
        return Some(TempEngine::SevenZip {
            filename: leaf_file.to_string(),
            creator_pid_low12: sevenzip_creator_pid_low12(c0),
        });
    }

    // 6. Bandizip: BNZ.<15hex>/<leaf> or ~bz.thumb
    if c0.starts_with("BNZ.") || c0.starts_with("~bz.thumb") {
        return Some(TempEngine::Bandizip {
            filename: leaf_file.to_string(),
        });
    }

    None
}

fn parse_winrar_pid(folder_name: &str) -> u32 {
    let stripped = folder_name
        .strip_prefix("Rar$DIa")
        .or_else(|| folder_name.strip_prefix("Rar$DRa"))
        .unwrap_or(folder_name);

    let digit_end = stripped
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(stripped.len());
    stripped[..digit_end].parse::<u32>().unwrap_or(0)
}

pub(super) fn sevenzip_creator_pid_low12(folder_name: &str) -> Option<u16> {
    let hex_part = folder_name.get(3..)?;
    if hex_part.len() < 3 || !hex_part.chars().take(3).all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    let mut pid_low_chars: Vec<char> = hex_part.chars().take(3).collect();
    pid_low_chars.reverse();
    let pid_low_hex: String = pid_low_chars.into_iter().collect();
    u16::from_str_radix(&pid_low_hex, 16).ok()
}

pub(super) fn parse_winrar_path_and_subfolder(
    text: &str,
    strip_paren_suffix: bool,
) -> Option<(String, String)> {
    let mut clean = text.split(" - ").next()?.trim();
    if strip_paren_suffix {
        clean = clean.split(" (").next()?.trim();
    }

    let (arc, sub) = split_archive_path(clean)?;
    let sub = sub.trim_matches(&['\\', '/'][..]);
    let subfolder = if sub.is_empty() {
        String::new()
    } else {
        sub.replace('\\', "/")
    };
    Some((arc.to_string(), subfolder))
}

#[cfg(test)]
pub(super) fn parse_winrar_window_title(title: &str) -> Option<String> {
    parse_winrar_path_and_subfolder(title, true).map(|(_, sub)| sub)
}

#[cfg(any(windows, test))]
pub(super) fn parse_winrar_address_text(text: &str) -> Option<String> {
    parse_winrar_path_and_subfolder(text, false).map(|(_, sub)| sub)
}

pub(super) fn parse_7z_folder_history(bytes: &[u8], candidates: &mut Vec<CandidateArchive>) {
    let u16_chars: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();

    let text = String::from_utf16_lossy(&u16_chars);
    for item in text.split('\0') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((arc_str, _)) = split_archive_path(trimmed) else {
            continue;
        };
        let p = PathBuf::from(arc_str);
        if p.is_file() {
            candidates.push(CandidateArchive::new(p));
        }
    }
}

pub(super) fn parse_7z_window_title(title: &str) -> Option<(String, Option<String>)> {
    let trimmed = title.split(" - ").next()?.trim();
    let (arc, sub) = split_archive_path(trimmed)?;
    let sub = sub.trim_matches(&['\\', '/'][..]);
    let known_subfolder = if sub.is_empty() {
        Some(String::new())
    } else {
        Some(sub.replace('\\', "/"))
    };
    Some((arc.to_string(), known_subfolder))
}

pub(super) fn parse_bandizip_window_title(title: &str) -> Option<CandidateArchive> {
    let clean = title.split(" - ").next()?.trim();
    let p = PathBuf::from(clean);
    p.is_file().then(|| CandidateArchive::new(p))
}

pub(super) fn parse_bandizip_archive_name(title: &str) -> Option<String> {
    let clean = title.split(" - ").next()?.trim();
    let p = Path::new(clean);
    if !is_supported_archive(p) {
        return None;
    }
    p.file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
}

pub(super) fn parse_peazip_window_title(title: &str) -> Option<CandidateArchive> {
    let mut cand = title.trim();
    if let Some(rest) = cand.strip_prefix("PeaZip - ") {
        cand = rest.trim();
    } else if let Some(rest) = cand.split(" - PeaZip").next() {
        cand = rest.trim();
    }
    let p = PathBuf::from(cand);
    p.is_file().then(|| CandidateArchive::new(p))
}
