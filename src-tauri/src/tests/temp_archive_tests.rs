use super::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::RwLock;

#[test]
fn required_fixture_opens_with_root_and_nested_entries() {
    let fixture = fixture_archive_string();
    let result = crate::archives::ArchiveCache::new(8)
        .prepare_archive(&fixture, None)
        .expect("required ZIP fixture must open");
    for name in [
        "export_1785518835803.apng",
        "New folder/export_1785518835803.apng",
    ] {
        assert!(
            result
                .files
                .iter()
                .any(|entry| entry.name == name && !entry.is_dir),
            "missing {name}"
        );
    }
}

#[test]
fn winzip_and_peazip_match_relative_paths_sizes_and_case() {
    let fixture = fixture_archive_string();
    let result = crate::archives::ArchiveCache::new(8)
        .prepare_archive(&fixture, None)
        .unwrap();
    let candidate = CandidateArchive::new(PathBuf::from(&fixture));
    for name in [
        "export_1785518835803.apng",
        "New folder/export_1785518835803.apng",
    ] {
        let entry = result
            .files
            .iter()
            .find(|entry| entry.name == name)
            .unwrap();
        let rel_entry = format!("/{}", name.replace('/', "\\").to_uppercase());
        for engine in [
            TempEngine::WinZip {
                rel_entry: rel_entry.clone(),
            },
            TempEngine::PeaZip {
                rel_entry: rel_entry.clone(),
            },
        ] {
            for size in [0, entry.size] {
                assert_eq!(
                    match_candidate_origin(&candidate, &engine, size, &result)
                        .unwrap()
                        .entry_name,
                    name
                );
            }
            assert_eq!(
                match_candidate_origin(&candidate, &engine, entry.size + 1, &result),
                None
            );
        }
    }
    for engine in [
        TempEngine::WinZip {
            rel_entry: "missing.apng".into(),
        },
        TempEngine::PeaZip {
            rel_entry: "missing.apng".into(),
        },
    ] {
        assert_eq!(
            match_candidate_origin(&candidate, &engine, 0, &result),
            None
        );
    }
}

#[test]
fn relative_path_matching_skips_directory_entries() {
    use crate::models::{ArchiveReadResult, FileEntry};
    let mut directory = FileEntry::new_archive_entry(
        "folder".into(),
        "folder".into(),
        String::new(),
        String::new(),
        0,
    );
    directory.is_dir = true;
    let result = ArchiveReadResult {
        archive_path: "fixture.zip".into(),
        files: vec![directory],
        encryption: None,
    };
    let candidate = CandidateArchive::new(PathBuf::from("fixture.zip"));
    for engine in [
        TempEngine::WinZip {
            rel_entry: "folder".into(),
        },
        TempEngine::PeaZip {
            rel_entry: "folder".into(),
        },
        TempEngine::WindowsExplorer {
            archive_filename: "fixture.zip".into(),
            rel_entry: "folder".into(),
        },
    ] {
        assert_eq!(
            match_candidate_origin(&candidate, &engine, 0, &result),
            None
        );
    }
}

#[test]
fn explorer_matcher_consumes_entry_context_before_discovery_prefilter() {
    let fixture = fixture_archive_string();
    let result = crate::archives::ArchiveCache::new(8)
        .prepare_archive(&fixture, None)
        .unwrap();
    let candidate = CandidateArchive::new(PathBuf::from(&fixture));
    let engine = TempEngine::WindowsExplorer {
        archive_filename: "unrelated.zip".into(),
        rel_entry: "New folder/export_1785518835803.apng".into(),
    };
    assert!(match_candidate_origin(&candidate, &engine, 0, &result).is_some());
}

#[test]
fn candidate_dedup_preserves_distinct_archives_and_prioritizes_context() {
    let engine = TempEngine::WinZip {
        rel_entry: "cover.png".into(),
    };
    let first = CandidateArchive::new(PathBuf::from(r"C:\fixtures\one.zip"));
    let second = CandidateArchive::new(PathBuf::from(r"C:\fixtures\two.zip"));
    let mut live = CandidateArchive::with_subfolder(
        PathBuf::from(r"c:\FIXTURES\ONE.ZIP"),
        Some("chapter".into()),
    );
    live.subfolder_index = Some(2);
    let result = deduplicate_candidate_archives(&engine, vec![second.clone(), first.clone(), live]);
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].path, first.path);
    assert_eq!(result[0].known_subfolder.as_deref(), Some("chapter"));
    assert_eq!(result[0].subfolder_index, Some(2));
    assert_eq!(result[1], second);
}

#[test]
fn sevenzip_conflict_stays_closed_after_later_duplicate() {
    let path = fixture_archive_path();
    let engine = TempEngine::SevenZip {
        filename: "cover.png".into(),
        creator_pid_low12: None,
    };
    let result = deduplicate_candidate_archives(
        &engine,
        vec![
            CandidateArchive::with_subfolder(path.clone(), Some("/Chapter/".into())),
            CandidateArchive::with_subfolder(path.clone(), Some("chapter\\".into())),
        ],
    );
    assert_eq!(result.len(), 1);
    assert!(result[0].known_subfolder.is_some());
    let result = deduplicate_candidate_archives(
        &engine,
        vec![
            CandidateArchive::with_subfolder(path.clone(), Some("chapter".into())),
            CandidateArchive::with_subfolder(path.clone(), Some(String::new())),
            CandidateArchive::with_subfolder(path, Some("chapter".into())),
        ],
    );
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].known_subfolder, None);
    assert_eq!(result[0].subfolder_index, None);
}

#[test]
fn peazip_title_formats_use_explicit_fixture_path() {
    let fixture = fixture_archive_string();
    for title in [
        format!("PeaZip - {fixture}"),
        format!("{fixture} - PeaZip"),
        fixture.clone(),
    ] {
        assert_eq!(
            parse_peazip_window_title(&title).unwrap().path,
            PathBuf::from(&fixture)
        );
    }
}

#[test]
fn cache_resolver_rejects_non_temp_input_without_live_discovery() {
    let fixture = fixture_archive_string();
    let mut cache = crate::archives::ArchiveCache::new(8);
    for path in [&fixture, r"C:\ordinary\missing.png", ""] {
        assert_eq!(
            resolve_temp_origin_with_cache(path, &mut cache)
                .unwrap(),
            None
        );
    }
    assert!(cache.prepare_archive(&fixture, None).is_ok());
}

#[test]
fn temp_parser_rejects_incomplete_or_invalid_archiver_folders() {
    for parts in [
        vec!["wz0gg", "image.png"],
        vec!["wz0123456", "image.png"],
        vec!["peazip-tmp", "other", "image.png"],
        vec!["7zOxyz", "image.png"],
        vec!["7zO81809E5E"],
    ] {
        assert_eq!(parse_temp_engine(&temp_path(&parts)), None, "{parts:?}");
    }
}

fn fixture_archive_path() -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test-files")
        .join("_archives")
        .join("zip.zip");
    assert!(
        path.is_file(),
        "required archive fixture missing: {}",
        path.display()
    );
    path
}

fn fixture_archive_string() -> String {
    let path = fixture_archive_path();
    path.canonicalize()
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

fn temp_path(parts: &[&str]) -> PathBuf {
    let mut path = std::env::temp_dir();
    for part in parts {
        path.push(part);
    }
    path
}

#[test]
fn test_parse_explorer_temp_path() {
    let p1 = temp_path(&[
        "8c8b0bbf-a0e0-48b1-bd41-8a199b9c66e5_zip.zip.6e5",
        "export.png",
    ]);
    assert_eq!(
        parse_temp_engine(&p1),
        Some(TempEngine::WindowsExplorer {
            archive_filename: "zip.zip".to_string(),
            rel_entry: "export.png".to_string(),
        })
    );

    let p2 = temp_path(&[
        "8fa2de21-bee0-40f5-b9a5-aa9c0e20449d_manga.cbz.49d",
        "chapter1",
        "01.png",
    ]);
    assert_eq!(
        parse_temp_engine(&p2),
        Some(TempEngine::WindowsExplorer {
            archive_filename: "manga.cbz".to_string(),
            rel_entry: "chapter1/01.png".to_string(),
        })
    );

    let p_legacy = temp_path(&["Temp42_comic.zip", "sub", "cover.jpg"]);
    assert_eq!(
        parse_temp_engine(&p_legacy),
        Some(TempEngine::WindowsExplorer {
            archive_filename: "comic.zip".to_string(),
            rel_entry: "sub/cover.jpg".to_string(),
        })
    );
}

#[test]
fn test_parse_peazip_temp_path() {
    let p1 = temp_path(&["peazip-tmp", ".ptmp0F5E47", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p1),
        Some(TempEngine::PeaZip {
            rel_entry: "export.png".to_string(),
        })
    );

    let p2 = temp_path(&["peazip-tmp", ".ptmp0F5E47", "New folder", "nested.png"]);
    assert_eq!(
        parse_temp_engine(&p2),
        Some(TempEngine::PeaZip {
            rel_entry: "New folder/nested.png".to_string(),
        })
    );
}

#[test]
fn test_parse_winzip_temp_path() {
    let p1 = temp_path(&["wz013b", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p1),
        Some(TempEngine::WinZip {
            rel_entry: "export.png".to_string(),
        })
    );

    let p2 = temp_path(&["wz78dc", "New folder", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p2),
        Some(TempEngine::WinZip {
            rel_entry: "New folder/export.png".to_string(),
        })
    );
}

#[test]
fn test_parse_winrar_temp_path_and_window_title() {
    let p_dialog = temp_path(&["Rar$DIa19052.17864.rartemp", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p_dialog),
        Some(TempEngine::WinRar {
            pid: 19052,
            filename: "export.png".to_string(),
        })
    );

    let p_drag = temp_path(&["Rar$DRa20180.20230.rartemp", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p_drag),
        Some(TempEngine::WinRar {
            pid: 20180,
            filename: "export.png".to_string(),
        })
    );

    assert_eq!(
        parse_winrar_window_title(r"archive.rar\New folder - WinRAR"),
        Some("New folder".to_string())
    );
    assert_eq!(
        parse_winrar_window_title(r"archive.rar\New folder (only 2 days left to buy a license)"),
        Some("New folder".to_string())
    );
    assert_eq!(
        parse_winrar_window_title(r"E:\path\archive.rar\New folder - WinRAR"),
        Some("New folder".to_string())
    );
    assert_eq!(
        parse_winrar_window_title(r"archive.rar - WinRAR"),
        Some(String::new())
    );
    assert_eq!(
        parse_winrar_window_title(r"E:\path\archive.rar - WinRAR"),
        Some(String::new())
    );
    assert_eq!(
        parse_winrar_window_title(r"archive.rar\ - WinRAR"),
        Some(String::new())
    );
}

#[test]
fn test_parse_7zip_temp_path_and_folder_history() {
    let p1 = temp_path(&["7zO81809E5E", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p1),
        Some(TempEngine::SevenZip {
            filename: "export.png".to_string(),
            creator_pid_low12: Some(0x818),
        })
    );

    let p2 = temp_path(&["7zE0564639E", "drag.png"]);
    assert_eq!(
        parse_temp_engine(&p2),
        Some(TempEngine::SevenZip {
            filename: "drag.png".to_string(),
            creator_pid_low12: Some(0x650),
        })
    );

    assert_eq!(sevenzip_creator_pid_low12("7zO81809E5E"), Some(0x818));
    assert_eq!(sevenzip_creator_pid_low12("7zO0564639E"), Some(0x650));

    // Mock UTF-16LE FolderHistory binary with fixture path
    let fixture = fixture_archive_string();
    let history_str = format!("{fixture}\\chapter1\\\0{fixture}\\\0");
    let bytes: Vec<u8> = history_str
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();

    let mut candidates = Vec::new();
    parse_7z_folder_history(&bytes, &mut candidates);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].known_subfolder, None);
    assert_eq!(candidates[1].known_subfolder, None);

    // Test parse_7z_window_title on existing test file
    let sub_title = format!(r"{fixture}\New folder\");
    let (_, known_sub) = parse_7z_window_title(&sub_title).expect("subfolder title");
    assert_eq!(known_sub, Some("New folder".to_string()));
    let root_title = format!(r"{fixture}\");
    let (_, known_sub) = parse_7z_window_title(&root_title).expect("root title");
    assert_eq!(known_sub, Some(String::new()));
    let bare_title = fixture.to_string();
    let (_, known_sub) = parse_7z_window_title(&bare_title).expect("bare title");
    assert_eq!(known_sub, Some(String::new()));
}

#[test]
fn test_parse_bandizip_temp_path_and_window_title() {
    let p1 = temp_path(&["BNZ.6aa4604625b3e2d", "export.png"]);
    assert_eq!(
        parse_temp_engine(&p1),
        Some(TempEngine::Bandizip {
            filename: "export.png".to_string(),
        })
    );

    let p2 = temp_path(&["~bz.thumb.abc", "thumb.png"]);
    assert_eq!(
        parse_temp_engine(&p2),
        Some(TempEngine::Bandizip {
            filename: "thumb.png".to_string(),
        })
    );

    assert!(
        parse_bandizip_window_title("nonexistent_test_archive_abc123.zip - Bandizip").is_none()
    );
    assert_eq!(
        parse_bandizip_archive_name("zip.zip - Bandizip (Standard) [Administrator]"),
        Some("zip.zip".to_string())
    );
    assert!(parse_peazip_window_title("PeaZip - nonexistent_test_archive_abc123.zip").is_none());
}

#[test]
fn test_ignore_non_temp_paths() {
    let normal_path = PathBuf::from(r"C:\Users\tester\Desktop\image.png");
    assert_eq!(parse_temp_engine(&normal_path), None);

    let drive_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test-files")
        .join("sample.png");
    assert_eq!(parse_temp_engine(&drive_path), None);

    let temp_named_folder = PathBuf::from(r"E:\work\temp\7zO81809E5E\export.png");
    assert_eq!(parse_temp_engine(&temp_named_folder), None);
}

#[test]
fn test_match_candidate_origin_subfolder_and_root() {
    let fixture = fixture_archive_string();
    let mut cache = crate::archives::ArchiveCache::new(50);
    let archive_result = cache
        .prepare_archive(&fixture, None)
        .expect("failed to open fixture");

    let engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".to_string(),
        creator_pid_low12: None,
    };

    // 1. When subfolder is "New folder", matches entry in "New folder"
    let cand_sub = CandidateArchive::with_subfolder(
        PathBuf::from(&fixture),
        Some("New folder".to_string()),
    );
    let origin_sub = match_candidate_origin(
        &cand_sub,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_sub,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "New folder/export_1785518835803.apng".to_string(),
        })
    );

    // 2. When subfolder is "" (explicit root), matches entry at root
    let cand_root = CandidateArchive::with_subfolder(
        PathBuf::from(&fixture),
        Some(String::new()),
    );
    let origin_root = match_candidate_origin(
        &cand_root,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_root,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "export_1785518835803.apng".to_string(),
        })
    );

    // 3. When known_subfolder is None and ambiguous duplicates exist, returns None (fails closed)
    let cand_none = CandidateArchive::new(PathBuf::from(&fixture));
    let origin_none = match_candidate_origin(
        &cand_none,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(origin_none, None);
}

#[test]
fn test_deduplicate_and_subfolder_override() {
    let fixture = fixture_archive_string();
    let mut cache = crate::archives::ArchiveCache::new(50);
    let archive_result = cache
        .prepare_archive(&fixture, None)
        .expect("failed to open fixture");

    let engine = TempEngine::Bandizip {
        filename: "export_1785518835803.apng".to_string(),
    };

    // When known_subfolder is Some("") (root) but subfolder_index is Some(0),
    // subfolder_index should take precedence and resolve to "New folder"
    let mut cand = CandidateArchive::with_subfolder(
        PathBuf::from(&fixture),
        Some(String::new()),
    );
    cand.subfolder_index = Some(0);

    let origin =
        match_candidate_origin(&cand, &engine, 0, &archive_result);
    assert_eq!(
        origin,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "New folder/export_1785518835803.apng".to_string(),
        })
    );
}

#[test]
fn test_explorer_entry_matching_uses_relative_path() {
    let fixture = fixture_archive_string();

    let mut cache = crate::archives::ArchiveCache::new(50);
    let archive_result = cache.prepare_archive(&fixture, None).unwrap();
    let candidate = CandidateArchive::new(PathBuf::from(&fixture));

    let nested_engine = TempEngine::WindowsExplorer {
        archive_filename: "zip.zip".to_string(),
        rel_entry: "New folder/export_1785518835803.apng".to_string(),
    };
    let nested_origin = match_candidate_origin(
        &candidate,
        &nested_engine,
        0,
        &archive_result,
    );
    assert_eq!(
        nested_origin,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "New folder/export_1785518835803.apng".to_string(),
        })
    );

    let root_engine = TempEngine::WindowsExplorer {
        archive_filename: "zip.zip".to_string(),
        rel_entry: "export_1785518835803.apng".to_string(),
    };
    let root_origin = match_candidate_origin(
        &candidate,
        &root_engine,
        0,
        &archive_result,
    );
    assert_eq!(
        root_origin,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture,
            entry_name: "export_1785518835803.apng".to_string(),
        })
    );
}

#[test]
fn test_7z_folder_history_dedup_and_subfolder_match() {
    let fixture = fixture_archive_string();
    let history_str = format!("{fixture}\\New folder\\\0{fixture}\\\0");
    let bytes: Vec<u8> = history_str
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();

    let mut candidates = Vec::new();
    parse_7z_folder_history(&bytes, &mut candidates);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].known_subfolder, None);
    assert_eq!(candidates[1].known_subfolder, None);

    // Add a live window candidate representing root view
    candidates.push(
        CandidateArchive::with_subfolder(
            PathBuf::from(&fixture),
            Some(String::new()),
        ),
    );

    let engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".to_string(),
        creator_pid_low12: None,
    };

    let deduped = deduplicate_candidate_archives(&engine, candidates);

    assert_eq!(deduped.len(), 1);
    // Live window root must be preserved and not overwritten
    assert_eq!(deduped[0].known_subfolder, Some(String::new()));

    let mut cache = crate::archives::ArchiveCache::new(50);
    let archive_result = cache.prepare_archive(&fixture, None).unwrap();
    let origin_root = match_candidate_origin(
        &deduped[0],
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_root,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "export_1785518835803.apng".to_string(),
        })
    );

    // When live window is in "New folder"
    let mut cand_sub = deduped[0].clone();
    cand_sub.known_subfolder = Some("New folder".to_string());
    let origin_sub = match_candidate_origin(
        &cand_sub,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_sub,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "New folder/export_1785518835803.apng".to_string(),
        })
    );
}

#[test]
fn test_winrar_window_title_and_subfolder_match() {
    let fixture = fixture_archive_string();
    let mut cache = crate::archives::ArchiveCache::new(50);
    let archive_result = cache.prepare_archive(&fixture, None).unwrap();

    let engine = TempEngine::WinRar {
        pid: 1234,
        filename: "export_1785518835803.apng".to_string(),
    };

    // 1. Root window title "zip.zip - WinRAR" -> matches root entry
    let sub_root = parse_winrar_window_title("zip.zip - WinRAR");
    assert_eq!(sub_root, Some(String::new()));
    let cand_root = CandidateArchive::with_subfolder(
        PathBuf::from(&fixture),
        sub_root,
    );
    let origin_root = match_candidate_origin(
        &cand_root,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_root,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "export_1785518835803.apng".to_string(),
        })
    );

    // 2. Subfolder window title "zip.zip\New folder - WinRAR" -> matches subfolder entry
    let sub_folder = parse_winrar_window_title(r"zip.zip\New folder - WinRAR");
    assert_eq!(sub_folder, Some("New folder".to_string()));
    let cand_folder = CandidateArchive::with_subfolder(
        PathBuf::from(&fixture),
        sub_folder,
    );
    let origin_folder = match_candidate_origin(
        &cand_folder,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_folder,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "New folder/export_1785518835803.apng".to_string(),
        })
    );
}

#[test]
fn test_nanazip_window_title_and_subfolder_match() {
    let fixture = fixture_archive_string();
    let mut cache = crate::archives::ArchiveCache::new(50);
    let archive_result = cache
        .prepare_archive(&fixture, None)
        .expect("failed to open fixture");

    let engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".to_string(),
        creator_pid_low12: None,
    };

    // 1. NanaZip root title "E:\...\zip.zip\" -> parses to explicit root Some("")
    let root_title = format!(r"{fixture}\");
    let (arc, sub_root) =
        parse_7z_window_title(&root_title).expect("failed to parse NanaZip root title");
    assert_eq!(arc, fixture);
    assert_eq!(sub_root, Some(String::new()));
    let cand_root = CandidateArchive::with_subfolder(
        PathBuf::from(arc),
        sub_root,
    );
    let origin_root = match_candidate_origin(
        &cand_root,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_root,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "export_1785518835803.apng".to_string(),
        })
    );

    // 2. NanaZip subfolder title "E:\...\zip.zip\New folder\" -> parses to subfolder Some("New folder")
    let sub_title = format!(r"{fixture}\New folder\");
    let (arc_sub, sub_folder) =
        parse_7z_window_title(&sub_title).expect("failed to parse NanaZip sub title");
    assert_eq!(arc_sub, fixture);
    assert_eq!(sub_folder, Some("New folder".to_string()));
    let cand_folder = CandidateArchive::with_subfolder(
        PathBuf::from(arc_sub),
        sub_folder,
    );
    let origin_folder = match_candidate_origin(
        &cand_folder,
        &engine,
        0,
        &archive_result,
    );
    assert_eq!(
        origin_folder,
        Some(crate::models::TempArchiveOrigin {
            archive_path: fixture.clone(),
            entry_name: "New folder/export_1785518835803.apng".to_string(),
        })
    );
}

#[test]
fn test_parse_nanazip_address_bar_paths() {
    let fixture = fixture_archive_string();
    let sub = format!(r"{fixture}\New folder\");
    let parsed_sub = parse_7z_window_title(&sub);
    assert_eq!(
        parsed_sub,
        Some((fixture.clone(), Some("New folder".to_string())))
    );

    let nested = r"C:\path\to\archive.7z\dir1\dir2\";
    let parsed_nested = parse_7z_window_title(nested);
    assert_eq!(
        parsed_nested,
        Some((
            r"C:\path\to\archive.7z".to_string(),
            Some("dir1/dir2".to_string())
        ))
    );

    let root_slash = format!(r"{fixture}\");
    let parsed_root = parse_7z_window_title(&root_slash);
    assert_eq!(parsed_root, Some((fixture.clone(), Some("".to_string()))));

    let parsed_no_slash = parse_7z_window_title(&fixture);
    assert_eq!(parsed_no_slash, Some((fixture, Some("".to_string()))));
}

#[test]
fn test_7z_nanazip_conflicting_live_context_fails_closed() {

    let path = fixture_archive_path();

    let candidates = vec![
        CandidateArchive::with_subfolder(path.clone(), Some(String::new())),
        CandidateArchive::with_subfolder(path.clone(), Some("New folder".to_string())),
    ];
    let engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".to_string(),
        creator_pid_low12: None,
    };
    let deduped = deduplicate_candidate_archives(&engine, candidates);

    assert_eq!(deduped.len(), 1);
    assert_eq!(deduped[0].known_subfolder, None);

    let candidates_reversed = vec![
        CandidateArchive::with_subfolder(path.clone(), Some("New folder".to_string())),
        CandidateArchive::with_subfolder(path.clone(), Some(String::new())),
    ];
    let deduped2 = deduplicate_candidate_archives(&engine, candidates_reversed);

    assert_eq!(deduped2.len(), 1);
    assert_eq!(deduped2[0].known_subfolder, None);

    let bandizip_engine = TempEngine::Bandizip {
        filename: "export_1785518835803.apng".to_string(),
    };
    let bandizip_deduped = deduplicate_candidate_archives(
        &bandizip_engine,
        vec![
            CandidateArchive::with_subfolder(path.clone(), Some(String::new())),
            CandidateArchive::with_subfolder(path, Some("New folder".to_string())),
        ],
    );

    assert_eq!(bandizip_deduped.len(), 1);
    assert_eq!(
        bandizip_deduped[0].known_subfolder,
        Some("New folder".to_string())
    );
}

#[test]
fn test_7z_nanazip_pid_hint_selects_matching_window() {

    let path = fixture_archive_path();
    let root = CandidateArchive::with_subfolder(path.clone(), Some(String::new()));
    let subfolder = CandidateArchive::with_subfolder(path, Some("New folder".to_string()));

    let selected = select_sevenzip_live_candidates(
        Some(0x650),
        vec![(0x1650, root.clone()), (0x1818, subfolder.clone())],
    );
    assert_eq!(selected, vec![root.clone()]);

    let unmatched = select_sevenzip_live_candidates(
        Some(0x999),
        vec![(0x1650, root.clone()), (0x1818, subfolder.clone())],
    );
    assert!(unmatched.is_empty());

    let no_hint =
        select_sevenzip_live_candidates(None, vec![(0x1650, root.clone()), (0x1818, subfolder)]);
    assert_eq!(no_hint.len(), 2);
}

#[test]
fn test_nanazip_match_candidate_origin_subfolder_vs_root() {
    use crate::models::{ArchiveReadResult, FileEntry};

    let fixture = fixture_archive_string();

    let arc_result = ArchiveReadResult {
        archive_path: fixture.clone(),
        files: vec![
            FileEntry::new_archive_entry(
                "export_1785518835803.apng".to_string(),
                "export_1785518835803.apng".to_string(),
                "apng".to_string(),
                String::new(),
                1000,
            ),
            FileEntry::new_archive_entry(
                "New folder/export_1785518835803.apng".to_string(),
                "New folder/export_1785518835803.apng".to_string(),
                "apng".to_string(),
                String::new(),
                1000,
            ),
        ],
        encryption: None,
    };

    let engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".to_string(),
        creator_pid_low12: None,
    };

    // Candidate with resolved subfolder "New folder" (from NanaZip address bar)
    let cand_sub =
        CandidateArchive::with_subfolder(PathBuf::from(&fixture), Some("New folder".to_string()));
    let origin_sub = match_candidate_origin(&cand_sub, &engine, 1000, &arc_result);
    assert!(origin_sub.is_some());
    assert_eq!(
        origin_sub.unwrap().entry_name,
        "New folder/export_1785518835803.apng"
    );

    // Candidate with root "" (NanaZip opened from root)
    let cand_root = CandidateArchive::with_subfolder(PathBuf::from(&fixture), Some(String::new()));
    let origin_root = match_candidate_origin(&cand_root, &engine, 1000, &arc_result);
    assert!(origin_root.is_some());
    assert_eq!(origin_root.unwrap().entry_name, "export_1785518835803.apng");
}

#[test]
fn non_sevenzip_engines_never_spawn_nanazip_uia_and_winzip_skips_window_enum() {
    let fixture = fixture_archive_string();
    let windows = vec![
        WindowInfo {
            hwnd: 101,
            pid: 0x1650,
            class_name: "NanaZip::FileManager".into(),
            title: "NanaZip".into(),
        },
        WindowInfo {
            hwnd: 102,
            pid: 4242,
            class_name: "WinRarWindow".into(),
            title: format!(r"{fixture}\New folder - WinRAR"),
        },
        WindowInfo {
            hwnd: 103,
            pid: 5555,
            class_name: "BandizipMain".into(),
            title: format!("{fixture} - Bandizip"),
        },
        WindowInfo {
            hwnd: 104,
            pid: 6666,
            class_name: "PeaZipMain".into(),
            title: format!("PeaZip - {fixture}"),
        },
        WindowInfo {
            hwnd: 105,
            pid: 7777,
            class_name: "CabinetWClass".into(),
            title: fixture_archive_path()
                .parent()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        },
    ];

    assert!(!engine_enumerates_windows(&TempEngine::WinZip {
        rel_entry: "export.png".into(),
    }));

    let non_sevenzip_engines = [
        TempEngine::WindowsExplorer {
            archive_filename: "zip.zip".into(),
            rel_entry: "export_1785518835803.apng".into(),
        },
        TempEngine::PeaZip {
            rel_entry: "export_1785518835803.apng".into(),
        },
        TempEngine::WinZip {
            rel_entry: "export_1785518835803.apng".into(),
        },
        TempEngine::WinRar {
            pid: 4242,
            filename: "export_1785518835803.apng".into(),
        },
        TempEngine::Bandizip {
            filename: "export_1785518835803.apng".into(),
        },
    ];

    for engine in &non_sevenzip_engines {
        let mut uia_calls = 0usize;
        let mut candidates = Vec::new();
        inspect_windows_for_engine(
            engine,
            &windows,
            &mut candidates,
            |_| None,
            |_| None,
            |_| {
                uia_calls += 1;
                Some(format!(r"{fixture}\New folder\"))
            },
            |_| (None, None),
        );
        assert_eq!(uia_calls, 0, "unexpected UIA call for {engine:?}");
    }

    let sevenzip_engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".into(),
        creator_pid_low12: Some(0x650),
    };
    let mut uia_calls = 0usize;
    let mut candidates = Vec::new();
    inspect_windows_for_engine(
        &sevenzip_engine,
        &windows,
        &mut candidates,
        |_| None,
        |_| None,
        |hwnd| {
            assert_eq!(hwnd, 101);
            uia_calls += 1;
            Some(format!(r"{fixture}\New folder\"))
        },
        |_| (None, None),
    );
    assert_eq!(uia_calls, 1);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path, PathBuf::from(&fixture));
    assert_eq!(candidates[0].known_subfolder.as_deref(), Some("New folder"));
}

#[test]
fn sevenzip_skips_addr_and_uia_probes_for_mismatched_pid_low12() {
    let fixture = fixture_archive_string();
    let windows = vec![
        WindowInfo {
            hwnd: 201,
            pid: 0x1818,
            class_name: "7-Zip::FM".into(),
            title: "7-Zip".into(),
        },
        WindowInfo {
            hwnd: 202,
            pid: 0x2818,
            class_name: "NanaZip::FileManager".into(),
            title: "NanaZip".into(),
        },
        WindowInfo {
            hwnd: 203,
            pid: 0x3650,
            class_name: "NanaZip::FileManager".into(),
            title: "NanaZip".into(),
        },
    ];
    let engine = TempEngine::SevenZip {
        filename: "export_1785518835803.apng".into(),
        creator_pid_low12: Some(0x650),
    };
    let mut addr_calls = Vec::new();
    let mut uia_calls = Vec::new();
    let mut candidates = Vec::new();
    inspect_windows_for_engine(
        &engine,
        &windows,
        &mut candidates,
        |_| None,
        |hwnd| {
            addr_calls.push(hwnd);
            None
        },
        |hwnd| {
            uia_calls.push(hwnd);
            Some(format!(r"{fixture}\New folder\"))
        },
        |_| (None, None),
    );
    assert_eq!(addr_calls, vec![203]);
    assert_eq!(uia_calls, vec![203]);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path, PathBuf::from(&fixture));
    assert_eq!(candidates[0].known_subfolder.as_deref(), Some("New folder"));
}

#[test]
fn scan_folder_archives_deduplicates_repeated_directories_and_skips_non_archives() {
    let dir = fixture_archive_path().parent().unwrap().to_path_buf();
    let dir_str = dir.to_string_lossy().to_string();
    let dir_upper = PathBuf::from(dir_str.to_uppercase());
    let dir_trailing = PathBuf::from(format!("{dir_str}\\"));

    let mut scanned_dirs = HashSet::new();
    let mut candidates = Vec::new();

    assert!(scan_folder_archives(&dir, &mut scanned_dirs, &mut candidates));
    let first_count = candidates.len();
    assert!(first_count > 0);
    assert!(candidates.iter().all(|c| is_supported_archive(&c.path)));

    assert!(!scan_folder_archives(&dir, &mut scanned_dirs, &mut candidates));
    assert!(!scan_folder_archives(
        &dir_upper,
        &mut scanned_dirs,
        &mut candidates
    ));
    assert!(!scan_folder_archives(
        &dir_trailing,
        &mut scanned_dirs,
        &mut candidates
    ));
    assert_eq!(scanned_dirs.len(), 1);
    assert_eq!(candidates.len(), first_count);
}

#[test]
fn explorer_prefilters_by_archive_filename_before_locking_archive_cache() {
    let fixture = fixture_archive_path();
    let cache = RwLock::new(crate::archives::ArchiveCache::new(8));

    let mismatched_engine = TempEngine::WindowsExplorer {
        archive_filename: "unrelated.zip".into(),
        rel_entry: "export_1785518835803.apng".into(),
    };
    let filtered = filter_candidates_for_engine(
        &mismatched_engine,
        vec![CandidateArchive::new(fixture.clone())],
    );
    assert!(filtered.is_empty());

    // Hold a read guard on the same thread; attempting cache.write() would deadlock.
    {
        let _read_guard = cache.read().unwrap();
        let origin = resolve_candidates_with_lock(
            &mismatched_engine,
            0,
            vec![CandidateArchive::new(fixture.clone())],
            &cache,
        )
        .unwrap();
        assert_eq!(origin, None);
    }

    let matching_engine = TempEngine::WindowsExplorer {
        archive_filename: "ZIP.ZIP".into(),
        rel_entry: "New folder/export_1785518835803.apng".into(),
    };
    let origin = resolve_candidates_with_lock(
        &matching_engine,
        0,
        vec![CandidateArchive::new(fixture)],
        &cache,
    )
    .unwrap();
    assert_eq!(
        origin.map(|o| o.entry_name),
        Some("New folder/export_1785518835803.apng".to_string())
    );
}

#[test]
fn unified_winrar_parser_and_formats_archive_extension_parity() {
    assert_eq!(
        parse_winrar_path_and_subfolder(
            r"C:\Comics (2024)\vol1.cbz\Chapter (1)",
            false
        ),
        Some((
            r"C:\Comics (2024)\vol1.cbz".to_string(),
            "Chapter (1)".to_string()
        ))
    );
    assert_eq!(
        parse_winrar_address_text(r"C:\Comics (2024)\vol1.cbz\Chapter (1) - WinRAR"),
        Some("Chapter (1)".to_string())
    );
    assert_eq!(
        parse_winrar_window_title(r"E:\İstanbul\archive.rar\Sub (evaluation copy)"),
        Some("Sub".to_string())
    );
    assert_eq!(
        parse_7z_window_title(r"E:\İstanbul\archive.CB7\dir1\dir2\"),
        Some((
            r"E:\İstanbul\archive.CB7".to_string(),
            Some("dir1/dir2".to_string())
        ))
    );

    for ext in ["zip", "CBZ", "rar", "cbr", "7z", "cb7", "tar", "cbt"] {
        assert!(is_supported_archive(std::path::Path::new(&format!("a.{ext}"))));
    }
    for ext in ["png", "jpg", "txt", "mp4", ""] {
        let name = if ext.is_empty() {
            "noext".to_string()
        } else {
            format!("a.{ext}")
        };
        assert!(!is_supported_archive(std::path::Path::new(&name)));
    }
}
