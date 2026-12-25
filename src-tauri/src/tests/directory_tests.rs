use super::*;
use crate::fs_fixtures::{in_config_subprocess, TempDir};
use crate::library::{read_gallery_metadata, read_library_nodes};

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn path_kinds_sizes_and_text_errors() {
    let temp = TempDir::new();
    let file = temp.0.join("image.png");
    let missing = temp.0.join("missing");
    fs::write(&file, b"image bytes").unwrap();
    assert_eq!(get_path_kind(text(&temp.0)), "directory");
    assert_eq!(get_path_kind(text(&file)), "file");
    assert_eq!(get_path_kind(text(&missing)), "missing");
    let sizes = get_file_sizes(vec![text(&file), text(&temp.0), text(&missing)]);
    assert_eq!(sizes.len(), 1);
    assert_eq!(sizes[&text(&file)], 11);
    assert_eq!(read_text_file(text(&file)).unwrap(), "image bytes");
    assert!(read_text_file(text(&missing)).is_err());
    fs::write(&file, [0xff]).unwrap();
    assert!(read_text_file(text(&file)).is_err());
    assert_eq!(
        read_directory_impl(&text(&missing), false, None)
            .err()
            .as_deref(),
        Some("Path does not exist")
    );
}

#[test]
#[cfg(windows)]
fn get_drives_returns_windows_root_paths() {
    let drives = get_drives();
    assert!(!drives.is_empty());
    for drive in &drives {
        assert_eq!(drive.len(), 3);
        assert!(drive.as_bytes()[0].is_ascii_uppercase());
        assert!(drive.ends_with(":\\"));
    }
}

#[test]
fn gallery_metadata_accepts_sparse_values_and_rejects_invalid_json() {
    let temp = TempDir::new();
    assert_eq!(read_gallery_metadata(&temp.0), (None, 0, false));
    let sidecar = temp.0.join("gallery.json");
    fs::write(&sidecar, "{").unwrap();
    assert_eq!(read_gallery_metadata(&temp.0), (None, 0, false));
    for value in [
        "null",
        "[]",
        r#"{"title":"","images":null}"#,
        r#"{"title":42,"images":{}}"#,
    ] {
        fs::write(&sidecar, value).unwrap();
        assert_eq!(read_gallery_metadata(&temp.0), (None, 0, true));
    }
    fs::write(
        &sidecar,
        r#"{"title":" Pages ","images":[null,1,{"unused":[1,2]}]}"#,
    )
    .unwrap();
    assert_eq!(
        read_gallery_metadata(&temp.0),
        (Some(" Pages ".into()), 3, true)
    );
}

#[test]
fn library_nodes_are_single_galleries_without_nested_tree() {
    let temp = TempDir::new();
    let series = temp.0.join("Series");
    fs::create_dir_all(&series).unwrap();
    fs::write(
        series.join("gallery.json"),
        r#"{"title":"Series Title","images":[{"filename":"Cover.jpg"}]}"#,
    )
    .unwrap();

    let nodes = read_library_nodes(&temp.0);
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "Series");
    assert_eq!(nodes[0].title.as_deref(), Some("Series Title"));
    assert!(nodes[0].is_gallery);
    assert_eq!(nodes[0].image_count, 1);
    assert!(nodes[0].children.is_empty());
}

#[test]
fn library_nodes_never_include_files_under_subdirectories() {
    let temp = TempDir::new();
    let provider = temp.0.join("Imgur");
    let album = provider.join("My Album");
    fs::create_dir_all(&album).unwrap();

    fs::write(provider.join("direct.png"), "image").unwrap();
    fs::write(album.join("001.png"), "placeholder").unwrap();
    fs::write(album.join("002.png"), "placeholder").unwrap();

    let nodes = read_library_nodes(&provider);
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "direct.png");
    assert!(!nodes[0].is_dir);

    fs::write(
        album.join("gallery.json"),
        r#"{"title":"My Album","images":[{"filename":"001.png"},{"filename":"002.png"}]}"#,
    )
    .unwrap();

    let nodes_with_gallery = read_library_nodes(&provider);
    assert_eq!(nodes_with_gallery.len(), 2);
    let gallery_node = nodes_with_gallery
        .iter()
        .find(|n| n.name == "My Album")
        .unwrap();
    assert!(gallery_node.is_dir);
    assert!(gallery_node.is_gallery);
    assert_eq!(gallery_node.image_count, 2);
    assert!(gallery_node.children.is_empty());
}

#[test]
fn create_placeholder_files_and_reject_traversal() {
    let temp = TempDir::new();
    let target = temp.0.join("placeholders");
    let filenames = vec!["001.png".to_string(), "002.png".to_string()];
    create_placeholder_files(text(&target), filenames).unwrap();

    assert!(target.join("001.png").is_file());
    assert!(target.join("002.png").is_file());
    assert_eq!(target.join("001.png").metadata().unwrap().len(), 0);

    // Existing file contents must not be truncated when AlreadyExists is hit.
    fs::write(target.join("001.png"), "keep").unwrap();
    create_placeholder_files(text(&target), vec!["001.png".to_string()]).unwrap();
    assert_eq!(fs::read_to_string(target.join("001.png")).unwrap(), "keep");

    for bad in ["", ".", "..", "../escape.png", "sub/001.png", r"sub\001.png"] {
        assert!(
            create_placeholder_files(text(&target), vec![bad.to_string()]).is_err(),
            "expected traversal filename {bad:?} to be rejected"
        );
    }
}

#[test]
fn remove_file_deletes_existing_and_ignores_missing() {
    let temp = TempDir::new();
    let temp_file = temp.0.join("remove_me.txt");
    fs::write(&temp_file, "hello").unwrap();
    assert!(temp_file.is_file());

    remove_file(text(&temp_file)).unwrap();
    assert!(!temp_file.exists());

    // Deleting a non-existent file must succeed as a no-op.
    remove_file(text(&temp_file)).unwrap();
}

#[test]
#[cfg(windows)]
fn robust_delete_handles_readonly_files_and_nested_folders() {
    use crate::platform::shell::{remove_dir_all_robust, remove_file_robust};

    let temp = TempDir::new();
    let nested = temp.0.join("nested/child");
    fs::create_dir_all(&nested).unwrap();
    let file = nested.join("readonly.png");
    fs::write(&file, "bytes").unwrap();
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    remove_dir_all_robust(&temp.0.join("nested")).unwrap();
    assert!(!temp.0.join("nested").exists());
    remove_dir_all_robust(&temp.0.join("nested")).unwrap();
    remove_file_robust(&file).unwrap();
}

#[test]
#[cfg(windows)]
fn move_to_recycle_bin_recovers_from_mta_thread_and_rejects_missing_path() {
    use crate::platform::gdi::{ComInitError, ScopedComInit};
    use crate::platform::shell::move_to_recycle_bin;

    let temp = TempDir::new();
    let missing = temp.0.join("missing-recycle-target.txt");
    let handle = std::thread::spawn(move || {
        let _mta = ScopedComInit::init_mta().expect("fresh thread should enter MTA");
        assert!(matches!(
            ScopedComInit::init_sta(),
            Err(ComInitError::ChangedMode)
        ));
        move_to_recycle_bin(&missing)
    });
    let err = handle
        .join()
        .expect("MTA test thread should not panic")
        .expect_err("missing path should fail via SHCreateItemFromParsingName");
    assert!(
        !err.to_string().contains("RPC_E_CHANGED_MODE"),
        "expected shell path error from STA worker, got: {err}"
    );
}

#[test]
fn isolated_directory_contracts() {
    if !in_config_subprocess(
        "QUIVIT_DIRECTORY_BASELINE_CHILD",
        |root| serde_json::json!({"frontend_data":{"library_path":root.join("Library")}}),
    ) {
        return;
    }
    let root = crate::config::override_config_dir().unwrap();
    let library = root.join("Library");

    // Reading the library tree when the Library folder does not exist yet must
    // return an empty list without creating the directory on disk.
    assert!(read_library_tree().unwrap().is_empty());
    assert!(!library.exists());

    // Missing path is a no-op; removing an existing path outside the Library root fails
    // without creating a missing Library root.
    let non_existent = root.join("missing-dir");
    tauri::async_runtime::block_on(remove_directory(text(&non_existent))).unwrap();
    let ordinary = root.join("ordinary");
    fs::create_dir(&ordinary).unwrap();
    assert!(tauri::async_runtime::block_on(remove_directory(text(&ordinary))).is_err());
    assert!(!library.exists());

    for name in [
        "page10.PNG",
        "page2.png",
        ".hidden.png",
        "clip.mp4",
        "book.zip",
        "notes.txt",
    ] {
        fs::write(ordinary.join(name), "bytes").unwrap();
    }
    crate::platform::attributes::set_hidden_attribute(&ordinary.join(".hidden.png"), true).unwrap();
    fs::create_dir(ordinary.join("folder")).unwrap();
    let result = read_directory_impl(&text(&ordinary), false, None).unwrap();
    assert!(!result.has_gallery_sidecar);
    assert_eq!(
        result
            .files
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["folder", "book.zip", "page2.png", "page10.PNG"]
    );
    assert_eq!(result.directory, text(&ordinary));
    assert_eq!(result.parent_directory, Some(text(&root)));
    assert_eq!(result.initial_index, 0);
    assert!(result.target_filename.is_empty());
    let selected = read_directory_impl(&text(&ordinary.join(".hidden.png")), false, None).unwrap();
    assert_eq!(selected.target_filename, ".hidden.png");
    assert_eq!(selected.files[selected.initial_index].name, ".hidden.png");
    let overridden = read_directory_impl(
        &text(&ordinary.join("page2.png")),
        false,
        Some("page10.PNG"),
    )
    .unwrap();
    assert_eq!(
        overridden.files[overridden.initial_index].name,
        "page10.PNG"
    );
    assert_eq!(
        read_directory_impl(&text(&ordinary), true, None)
            .unwrap()
            .files
            .len(),
        5
    );
    fs::write(ordinary.join("gallery.json"), "{}").unwrap();
    let gallery = read_directory_impl(&text(&ordinary), false, None).unwrap();
    assert!(gallery.has_gallery_sidecar);
    assert!(gallery.files.iter().any(|entry| entry.name == "clip.mp4"));
    assert_eq!(
        find_directory_metadata(text(&ordinary))
            .unwrap()
            .map(|m| m.content),
        None
    );
    fs::create_dir(&library).unwrap();
    for name in METADATA_FILENAMES.iter().rev() {
        fs::write(library.join(name.to_uppercase()), name).unwrap();
    }
    let metadata = find_directory_metadata(text(&library)).unwrap().unwrap();
    assert_eq!(metadata.content, "comicinfo.xml");
    assert_eq!(metadata.dir_path, text(&library));
    fs::remove_file(&metadata.meta_path).unwrap();
    assert_eq!(
        find_directory_metadata(text(&library.join("META.JSON")))
            .unwrap()
            .unwrap()
            .content,
        "comicinfo.json"
    );
    let provider = library.join("provider");
    fs::create_dir(&provider).unwrap();
    fs::write(provider.join("clip.mp4"), "video").unwrap();
    fs::write(provider.join("book.zip"), "archive").unwrap();
    assert!(read_directory_impl(&text(&provider), false, None)
        .unwrap()
        .files
        .iter()
        .any(|entry| entry.name == "clip.mp4"));
    assert_eq!(
        read_library_nodes(&provider)
            .iter()
            .map(|node| node.name.as_str())
            .collect::<Vec<_>>(),
        ["clip.mp4"]
    );
    assert_eq!(read_library_tree().unwrap()[0].name, "provider");
    let nested = provider.join("new/page.txt");
    write_text_file(text(&nested), "first".into()).unwrap();
    write_text_file(text(&nested), "updated".into()).unwrap();
    create_placeholder_files(text(nested.parent().unwrap()), vec!["page.txt".into()]).unwrap();
    assert_eq!(fs::read_to_string(&nested).unwrap(), "updated");
    fs::write(provider.join(".quivit-library-move.lock"), "lock").unwrap();
    assert!(write_text_file(text(&root.join("unrelated/file")), "allowed".into()).is_ok());
    fs::write(library.join(".quivit-library-move.lock"), "lock").unwrap();
    assert!(write_text_file(text(&nested), "blocked".into()).is_err());
    assert!(create_placeholder_files(text(&provider), vec!["blocked.png".into()]).is_err());
    assert!(remove_file(text(&nested)).is_err());
    fs::remove_file(library.join(".quivit-library-move.lock")).unwrap();
    fs::remove_file(provider.join(".quivit-library-move.lock")).unwrap();
    assert!(remove_directory_impl(text(&library)).is_err());
    assert!(remove_directory_impl(text(&ordinary)).is_err());
    assert!(ordinary.is_dir());
}
