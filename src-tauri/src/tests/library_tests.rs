use super::*;
use crate::fs_fixtures::{in_config_subprocess, TempDir};
use std::sync::atomic::AtomicBool;

fn app_config(data: serde_json::Value) -> AppConfig {
    AppConfig {
        frontend_data: data,
        ..AppConfig::default()
    }
}

#[test]
fn lock_creation_preserves_owner_and_finds_locked_ancestors() {
    let temp = TempDir::new();
    let nested = temp.0.join("nested");
    fs::create_dir(&nested).unwrap();
    let target = nested.join("missing/page.png");
    assert!(relocation_lock_ancestor(&target).is_none());
    let lock = temp.0.join(LIBRARY_MOVE_LOCK_FILE);
    create_lock(&lock, "owner").unwrap();
    assert!(create_lock(&lock, "other").is_err());
    assert_eq!(fs::read_to_string(&lock).unwrap(), "owner");
    assert_eq!(relocation_lock_ancestor(&target), Some(temp.0.clone()));
    assert_eq!(relocation_lock_ancestor(&nested), Some(temp.0.clone()));
}

#[cfg(windows)]
fn junction(path: &Path, target: &Path) {
    let script = format!(
        "New-Item -ItemType Junction -Path '{}' -Target '{}' -ErrorAction Stop | Out-Null",
        path.to_string_lossy().replace('\'', "''"),
        target.to_string_lossy().replace('\'', "''")
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(windows)]
#[test]
fn relocation_rejects_junctions_without_copying_their_targets() {
    let temp = TempDir::new();
    let source = temp.0.join("source");
    let outside = temp.0.join("outside");
    let destination = temp.0.join("destination");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(outside.join("keep.png"), "keep").unwrap();
    let link = source.join("link");
    junction(&link, &outside);
    assert!(is_reparse_point(&link).unwrap());
    assert!(ensure_empty_writable_destination(&destination, &link)
        .unwrap_err()
        .contains("reparse"));
    let mut copied = Vec::new();
    assert!(
        copy_library_tree(&source, &source, &destination, &mut copied)
            .unwrap_err()
            .contains("reparse")
    );
    assert!(copied.is_empty());
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    fs::remove_dir(&link).unwrap();
    assert_eq!(
        fs::read_to_string(outside.join("keep.png")).unwrap(),
        "keep"
    );
}

#[test]
fn path_prefixes_respect_separator_boundaries() {
    let root = Path::new(r"C:\Library");
    assert!(path_is_within(root, root));
    assert!(path_is_within(Path::new("C:/Library/sub/page.png"), root));
    assert!(path_is_within(Path::new("C:/Library/"), root));
    assert!(!path_is_within(Path::new(r"C:\Library2\page.png"), root));
    assert!(!path_is_within(Path::new(r"C:\Lib"), root));
    #[cfg(windows)]
    {
        assert!(path_is_within(Path::new(r"c:\LIBRARY\page.png"), root));
        assert!(same_path(Path::new(r"\\?\C:\Library"), root));
        assert!(is_filesystem_root(Path::new(r"C:\")));
    }
    assert!(!is_filesystem_root(root));
}

#[test]
fn remap_updates_resume_favorites_archive_entries_and_sort_keys() {
    let mut config = app_config(serde_json::json!({
        "last_opened_path": "C:/Library/series",
        "last_active_image": {"container": "C:/Library/book.zip", "path": "C:/Outside/page.png", "index": 4},
        "favorites": {"loadouts": [{"items": [
            {"path": "C:/Library/book.zip|nested/page.png", "name": "keep"},
            {"path": "C:/Library2/other.png"}, null, {"no_path": true}
        ]}]},
        "directory_sort": {"C:/Library/series": {"col": "name"}, "C:/Library2": "unchanged"},
        "unrelated": "C:/Library/unchanged"
    }));
    remap_library_paths(&mut config, Path::new("C:/Library"), Path::new("D:/Moved"));
    let data = &config.frontend_data;
    assert_eq!(data["last_opened_path"], r"D:\Moved\series");
    assert_eq!(data["last_active_image"]["container"], r"D:\Moved\book.zip");
    assert_eq!(data["last_active_image"]["path"], "C:/Outside/page.png");
    assert_eq!(data["last_active_image"]["index"], 4);
    let items = &data["favorites"]["loadouts"][0]["items"];
    assert_eq!(items[0]["path"], r"D:\Moved\book.zip|nested/page.png");
    assert_eq!(items[0]["name"], "keep");
    assert_eq!(items[1]["path"], "C:/Library2/other.png");
    assert!(data["directory_sort"].get("C:/Library/series").is_none());
    assert_eq!(data["directory_sort"][r"D:\Moved\series"]["col"], "name");
    assert_eq!(data["directory_sort"]["C:/Library2"], "unchanged");
    assert_eq!(data["unrelated"], "C:/Library/unchanged");
    #[cfg(windows)]
    assert_eq!(
        remap_path(
            r"c:\LIBRARY\page.png",
            Path::new(r"C:\Library"),
            Path::new(r"D:\Moved")
        ),
        Some(r"D:\Moved\page.png".into())
    );
    let mut malformed = app_config(serde_json::Value::Null);
    remap_library_paths(
        &mut malformed,
        Path::new("C:/Library"),
        Path::new("D:/Moved"),
    );
    assert!(malformed.frontend_data.is_null());
}

#[test]
fn live_state_replaces_stale_options_without_overwriting_preferences() {
    let current = app_config(
        serde_json::json!({"last_opened_path":"live", "favorites":{"loadouts":[]}, "directory_sort":{}, "favorites_collapsed":true}),
    );
    let mut target = app_config(
        serde_json::json!({"theme":"dark", "last_active_image":{"path":"stale"}, "last_opened_path":"stale", "continue_last":false}),
    );
    carry_live_library_state(&mut target, &current);
    assert_eq!(target.frontend_data["theme"], "dark");
    assert!(target.frontend_data.get("last_opened_path").is_none());
    assert!(target.frontend_data.get("last_active_image").is_none());
    assert_eq!(
        target.frontend_data["favorites"],
        current.frontend_data["favorites"]
    );
    assert_eq!(target.frontend_data["favorites_collapsed"], true);
    target.frontend_data["continue_last"] = true.into();
    carry_live_library_state(&mut target, &current);
    assert_eq!(target.frontend_data["last_opened_path"], "live");
}

#[test]
fn retired_history_excludes_destination_and_bounds_old_entries() {
    let temp = TempDir::new();
    let destination = temp.0.join("destination");
    let source = temp.0.join("source");
    let mut paths = (0..20)
        .map(|index| serde_json::json!(temp.0.join(format!("old{index}"))))
        .collect::<Vec<_>>();
    paths.push(serde_json::json!(destination));
    paths.push(serde_json::json!("relative"));
    paths.push(serde_json::Value::Null);
    let current = app_config(serde_json::json!({"retired_library_paths":paths}));
    let mut target = AppConfig::default();
    retain_retired_library_path(&mut target, &current, &source, &destination);
    let retired = target.frontend_data[RETIRED_LIBRARY_PATHS_KEY]
        .as_array()
        .unwrap();
    assert_eq!(retired.len(), RETIRED_LIBRARY_PATH_LIMIT);
    assert_eq!(
        retired.last().unwrap(),
        &serde_json::json!(config::display_path(&source))
    );
    assert!(!retired.contains(&serde_json::json!(config::display_path(&destination))));
    assert_eq!(retired[0], config::display_path(&temp.0.join("old5")));
}

#[test]
fn destination_validation_rejects_overlap_and_preserves_existing_files() {
    let temp = TempDir::new();
    let source = temp.0.join("source");
    let destination = temp.0.join("destination");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    assert!(ensure_empty_writable_destination(&source, &destination).is_ok());
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    assert!(ensure_empty_writable_destination(&source, Path::new("relative")).is_err());
    assert!(ensure_empty_writable_destination(&source, &temp.0.join("missing")).is_err());
    assert!(ensure_empty_writable_destination(&source, &source).is_err());
    let child = source.join("child");
    fs::create_dir(&child).unwrap();
    assert!(ensure_empty_writable_destination(&source, &child).is_err());
    assert!(ensure_empty_writable_destination(&source, &temp.0).is_err());
    fs::write(destination.join("existing"), "keep").unwrap();
    assert!(ensure_empty_writable_destination(&source, &destination).is_err());
    assert_eq!(
        fs::read_to_string(destination.join("existing")).unwrap(),
        "keep"
    );
}

#[test]
fn copy_verification_and_owned_staging_cleanup() {
    let temp = TempDir::new();
    let source = temp.0.join("source");
    let staging = temp.0.join("staging");
    fs::create_dir_all(source.join("nested/empty")).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::write(source.join("nested/page.png"), "bytes").unwrap();
    fs::write(source.join(LIBRARY_MOVE_LOCK_FILE), "lock").unwrap();
    let mut copied = Vec::new();
    copy_library_tree(&source, &source, &staging, &mut copied).unwrap();
    assert_eq!(copied.len(), 1);
    assert!(staging.join("nested/empty").is_dir());
    assert!(!staging.join(LIBRARY_MOVE_LOCK_FILE).exists());
    verify_library_copy(&staging, &copied).unwrap();
    fs::write(staging.join("nested/page.png"), "shorter than expected").unwrap();
    assert!(verify_library_copy(&staging, &copied).is_err());
    fs::remove_file(staging.join("nested/page.png")).unwrap();
    assert!(verify_library_copy(&staging, &copied).is_err());
    assert!(clear_owned_tree(&staging, "owned").is_err());
    write_staging_marker(&staging, "owned").unwrap();
    fs::write(staging_marker_path(&staging, "owned"), "other").unwrap();
    assert!(clear_owned_tree(&staging, "owned").is_err());
    assert!(staging.is_dir());
    write_staging_marker(&staging, "owned").unwrap();
    clear_owned_tree(&staging, "owned").unwrap();
    assert!(!staging.exists());
}

#[test]
fn staging_publish_refuses_changed_destination_and_restores_empty_on_failure() {
    let temp = TempDir::new();
    let destination = temp.0.join("destination");
    let staging = temp.0.join("staging");
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("keep"), "keep").unwrap();
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("page.png"), "bytes").unwrap();
    assert!(publish_staging(&staging, &destination).is_err());
    assert_eq!(
        fs::read_to_string(destination.join("keep")).unwrap(),
        "keep"
    );
    fs::remove_file(destination.join("keep")).unwrap();
    assert!(publish_staging(&temp.0.join("missing"), &destination).is_err());
    assert!(destination.is_dir());
    publish_staging(&staging, &destination).unwrap();
    assert!(!staging.exists());
    assert_eq!(
        fs::read_to_string(destination.join("page.png")).unwrap(),
        "bytes"
    );
}

#[test]
fn isolated_library_locks_and_capture_contracts() {
    if !in_config_subprocess(
        "QUIVIT_LIBRARY_BASELINE_CHILD",
        |root| serde_json::json!({"frontend_data":{"library_path":root.join("Library"),"retired_library_paths":[root.join("Retired")]}}),
    ) {
        return;
    }
    let base = config::override_config_dir().unwrap();
    let root = config::configured_library_dir().unwrap();
    fs::create_dir(&root).unwrap();
    let source = fs::canonicalize(&root).unwrap();
    let destination = base.join("destination");
    assert!(library_write_scope(&root.join("page.png"))
        .unwrap()
        .is_some());
    assert!(ensure_library_write_allowed(&base.join("Retired/page.png")).is_err());
    assert!(ensure_library_write_allowed(&base.join("Retired2/page.png")).is_ok());
    assert!(!library_move_in_progress().unwrap());
    assert!(LibraryMoveLock::acquire(&base, &destination).is_err());
    let lock = LibraryMoveLock::acquire(&source, &destination).unwrap();
    assert!(library_move_in_progress().unwrap());
    assert!(LibraryMoveLock::acquire(&source, &destination).is_err());
    assert!(ensure_library_write_allowed(&root.join("page.png")).is_err());
    assert!(ensure_library_write_allowed(&base.join("outside/page.png")).is_ok());
    let capture = base.join("capture.png");
    fs::write(&capture, "capture bytes").unwrap();
    let capture_hash = crate::image_import::file_hash(&capture).unwrap();
    let image = crate::image_import::PreparedImage {
        path: capture.clone(),
        filename: "capture.png".into(),
        hash: capture_hash.clone(),
    };
    let cancelled = AtomicBool::new(false);
    let error = publish_captured_image(&image, &cancelled).unwrap_err();
    assert!(error.is_retryable());
    drop(lock);
    assert!(!library_move_in_progress().unwrap());
    assert!(!source.join(LIBRARY_MOVE_LOCK_FILE).exists());
    assert!(!base.join(CONFIG_MOVE_LOCK_FILE).exists());
    let published = publish_captured_image(&image, &cancelled).unwrap();
    assert_eq!(fs::read(&published).unwrap(), b"capture bytes");
    assert_eq!(
        publish_captured_image(&image, &cancelled).unwrap(),
        published
    );
    // Duplicate collision reuses PreparedImage.hash without re-reading image.path.
    let detached_image = crate::image_import::PreparedImage {
        path: base.join("nonexistent-source.png"),
        filename: "capture.png".into(),
        hash: capture_hash,
    };
    assert_eq!(
        publish_captured_image(&detached_image, &cancelled).unwrap(),
        published
    );
    fs::write(&published, "conflicting bytes").unwrap();
    let error = publish_captured_image(&image, &cancelled).unwrap_err();
    assert!(!error.is_retryable());
    assert!(error.to_string().contains("different file"));
    assert_eq!(fs::read_to_string(&published).unwrap(), "conflicting bytes");
    cancelled.store(true, Ordering::SeqCst);
    let error = publish_captured_image(&image, &cancelled).unwrap_err();
    assert!(!error.is_retryable());
    assert_eq!(error.to_string(), "Drop cancelled");
    assert_eq!(fs::read_dir(root.join("Misc")).unwrap().count(), 1);
    let mut retained = LibraryMoveLock::acquire(&source, &destination).unwrap();
    retained.retain_library_lock();
    drop(retained);
    assert!(source.join(LIBRARY_MOVE_LOCK_FILE).exists());
    assert!(!base.join(CONFIG_MOVE_LOCK_FILE).exists());
    fs::remove_file(source.join(LIBRARY_MOVE_LOCK_FILE)).unwrap();
    fs::write(source.join(LIBRARY_MOVE_LOCK_FILE), "existing").unwrap();
    assert!(LibraryMoveLock::acquire(&source, &destination).is_err());
    assert!(!base.join(CONFIG_MOVE_LOCK_FILE).exists());
    assert_eq!(
        fs::read_to_string(source.join(LIBRARY_MOVE_LOCK_FILE)).unwrap(),
        "existing"
    );
    fs::remove_file(source.join(LIBRARY_MOVE_LOCK_FILE)).unwrap();
    cancelled.store(false, Ordering::SeqCst);
    fs::remove_file(&published).unwrap();
    fs::remove_file(&capture).unwrap();
    let error = publish_captured_image(&image, &cancelled).unwrap_err();
    assert!(!error.is_retryable());
    assert_eq!(fs::read_dir(root.join("Misc")).unwrap().count(), 0);
    #[cfg(windows)]
    {
        let outside = base.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(root.join("Misc")).unwrap();
        junction(&root.join("Misc"), &outside);
        let error = publish_captured_image(&image, &cancelled).unwrap_err();
        assert!(!error.is_retryable());
        assert!(error.to_string().contains("reparse"));
        fs::remove_dir(root.join("Misc")).unwrap();
        fs::remove_dir(&root).unwrap();
        junction(&root, &outside);
        let error = publish_captured_image(&image, &cancelled).unwrap_err();
        assert!(!error.is_retryable());
        assert!(error.to_string().contains("reparse"));
        fs::remove_dir(&root).unwrap();
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}

#[test]
fn active_library_root_stays_writable_despite_retired_history() {
    if !in_config_subprocess("QUIVIT_LIBRARY_RETIRED_ACTIVE_CHILD", |root| {
        let active = root.join("Library");
        serde_json::json!({
            "frontend_data": {
                "library_path": active,
                "retired_library_paths": [active]
            }
        })
    }) {
        return;
    }
    // Regression guard: the retired list is append-only history and may
    // name the active root after a move back to a prior location. Writes
    // under the configured root must still be allowed.
    let root = config::configured_library_dir().expect("library dir resolves");
    assert!(ensure_library_write_allowed(&root.join("probe")).is_ok());
    // Reading tree on a missing library dir must not create it.
    assert!(read_library_tree().unwrap().is_empty());
    assert!(!root.exists());
}

#[test]
fn remap_path_handles_trailing_separators_and_verbatim_prefixes() {
    assert_eq!(
        remap_path(
            "C:/Library/",
            Path::new("C:/Library"),
            Path::new("D:/Moved")
        ),
        Some(r"D:\Moved".into())
    );
    assert_eq!(
        remap_path(
            "C:/Library/sub/page.png",
            Path::new("C:/Library/"),
            Path::new("D:/Moved")
        ),
        Some(r"D:\Moved\sub\page.png".into())
    );
    #[cfg(windows)]
    {
        assert_eq!(
            remap_path(
                r"\\?\C:\Library\sub\page.png",
                Path::new(r"C:\Library"),
                Path::new(r"D:\Moved")
            ),
            Some(r"D:\Moved\sub\page.png".into())
        );
        assert!(path_is_within(Path::new(r"C:\foo"), Path::new(r"C:\")));
    }
}

#[test]
fn remove_old_library_with_backoff_removes_existing_and_ignores_missing() {
    let temp = TempDir::new();
    let folder = temp.0.join("old-library");
    fs::create_dir_all(folder.join("Misc")).unwrap();
    fs::write(folder.join("Misc/page.png"), b"ok").unwrap();
    remove_old_library_with_backoff(&folder).unwrap();
    assert!(!folder.exists());
    remove_old_library_with_backoff(&folder).unwrap();
}

#[test]
fn move_library_relocates_files_updates_config_and_invokes_hooks() {
    if !in_config_subprocess("QUIVIT_LIBRARY_MOVE_HAPPY_CHILD", |root| {
        let source = root.join("Source");
        let misc = source.join("Misc");
        serde_json::json!({
            "frontend_data": {
                "library_path": source,
                "last_opened_path": misc,
                "favorites": {
                    "loadouts": [{
                        "items": [{ "path": misc.join("page.png"), "name": "page" }]
                    }]
                },
                "directory_sort": {
                    misc.to_string_lossy().into_owned(): { "col": "name" }
                }
            }
        })
    }) {
        return;
    }

    let base = config::override_config_dir().unwrap();
    let source = config::configured_library_dir().unwrap();
    let destination = base.join("Destination");
    fs::create_dir_all(source.join("Misc")).unwrap();
    fs::write(source.join("Misc/page.png"), b"hello").unwrap();
    fs::create_dir(&destination).unwrap();
    let expected_source = config::display_path(&fs::canonicalize(&source).unwrap());
    let expected_dest = config::display_path(&fs::canonicalize(&destination).unwrap());

    let current = config::load_config(&base);
    let events = std::cell::RefCell::new(Vec::new());
    let emitted = std::cell::RefCell::new(None);
    let result = move_library(
        &base,
        current,
        destination.to_string_lossy().into_owned(),
        |path| {
            assert!(same_path(path, &destination));
            events.borrow_mut().push("validate");
            Ok(())
        },
        || events.borrow_mut().push("cancel"),
        || {
            events.borrow_mut().push("rebind");
            Ok(())
        },
        |old_path, new_path| {
            events.borrow_mut().push("emit");
            *emitted.borrow_mut() = Some((old_path.to_string(), new_path.to_string()));
        },
    )
    .unwrap();

    assert_eq!(result.old_path, expected_source);
    assert_eq!(result.library_path, expected_dest);
    assert!(result.cleanup_warning.is_none());
    assert!(result.watcher_warning.is_none());
    assert_eq!(
        *events.borrow(),
        vec!["validate", "cancel", "rebind", "emit"]
    );
    assert_eq!(
        *emitted.borrow(),
        Some((expected_source.clone(), expected_dest.clone()))
    );
    assert_eq!(fs::read(destination.join("Misc/page.png")).unwrap(), b"hello");
    assert!(!source.exists());
    assert!(!library_move_in_progress().unwrap());

    assert!(same_path(&config::configured_library_dir().unwrap(), &destination));
    assert!(config::retired_library_paths()
        .iter()
        .any(|path| same_path(path, &source)));

    let persisted = config::load_config(&base);
    let expected_misc = config::display_path(&destination.join("Misc"));
    let expected_page = config::display_path(&destination.join("Misc/page.png"));
    assert_eq!(persisted.frontend_data[LIBRARY_PATH_KEY], expected_dest);
    assert_eq!(persisted.frontend_data["last_opened_path"], expected_misc);
    assert_eq!(
        persisted.frontend_data["favorites"]["loadouts"][0]["items"][0]["path"],
        expected_page
    );
    assert_eq!(
        persisted.frontend_data["directory_sort"][&expected_misc]["col"],
        "name"
    );
}

#[test]
fn move_library_validate_watch_failure_aborts_without_side_effects() {
    if !in_config_subprocess("QUIVIT_LIBRARY_MOVE_VALIDATE_FAIL_CHILD", |root| {
        serde_json::json!({
            "frontend_data": {
                "library_path": root.join("Source")
            }
        })
    }) {
        return;
    }

    let base = config::override_config_dir().unwrap();
    let source = config::configured_library_dir().unwrap();
    let destination = base.join("Destination");
    fs::create_dir_all(source.join("Misc")).unwrap();
    fs::write(source.join("Misc/page.png"), b"keep").unwrap();
    fs::create_dir(&destination).unwrap();

    let current = config::load_config(&base);
    let hook_called = std::cell::Cell::new(false);
    let err = move_library(
        &base,
        current,
        destination.to_string_lossy().into_owned(),
        |_| Err("watch rejected".into()),
        || hook_called.set(true),
        || {
            hook_called.set(true);
            Ok(())
        },
        |_, _| hook_called.set(true),
    )
    .unwrap_err();

    assert_eq!(err, "watch rejected");
    assert!(!hook_called.get());
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    assert_eq!(fs::read(source.join("Misc/page.png")).unwrap(), b"keep");
    assert!(same_path(&config::configured_library_dir().unwrap(), &source));
    assert!(!library_move_in_progress().unwrap());
}

#[test]
fn move_library_rolls_back_destination_when_config_save_fails() {
    if !in_config_subprocess("QUIVIT_LIBRARY_MOVE_SAVE_FAIL_CHILD", |root| {
        serde_json::json!({
            "frontend_data": {
                "library_path": root.join("Source")
            }
        })
    }) {
        return;
    }

    let base = config::override_config_dir().unwrap();
    let source = config::configured_library_dir().unwrap();
    let destination = base.join("Destination");
    fs::create_dir_all(source.join("Misc")).unwrap();
    fs::write(source.join("Misc/page.png"), b"keep").unwrap();
    fs::create_dir(&destination).unwrap();
    // Force write_split_config's first atomic_write (quivit_state.tmp) to fail
    // without touching quivit_config.json or any live roaming config.
    fs::create_dir(base.join("quivit_state.tmp")).unwrap();

    let current = config::load_config(&base);
    let cancelled = std::cell::Cell::new(false);
    let post_save_called = std::cell::Cell::new(false);
    let err = move_library(
        &base,
        current,
        destination.to_string_lossy().into_owned(),
        |_| Ok(()),
        || cancelled.set(true),
        || {
            post_save_called.set(true);
            Ok(())
        },
        |_, _| post_save_called.set(true),
    )
    .unwrap_err();

    assert!(err.contains("settings were not updated"), "{err}");
    assert!(cancelled.get());
    assert!(!post_save_called.get());
    assert!(destination.is_dir());
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    assert_eq!(fs::read(source.join("Misc/page.png")).unwrap(), b"keep");
    assert!(same_path(&config::configured_library_dir().unwrap(), &source));
    assert!(!library_move_in_progress().unwrap());
    let persisted = config::load_config(&base);
    assert!(same_path(
        Path::new(persisted.frontend_data[LIBRARY_PATH_KEY].as_str().unwrap()),
        &source
    ));
}
