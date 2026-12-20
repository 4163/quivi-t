use super::*;
use crate::fs_fixtures::{in_config_subprocess, TempDir};

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn path_kinds_sizes_and_text_errors() {
    let temp = TempDir::new();
    let file = temp.0.join("image.png");
    let missing = temp.0.join("missing");
    fs::write(&file, b"image bytes").unwrap();
    assert_eq!(get_path_kind(&text(&temp.0)), "directory");
    assert_eq!(get_path_kind(&text(&file)), "file");
    assert_eq!(get_path_kind(&text(&missing)), "missing");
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
fn robust_delete_handles_readonly_files_and_nested_folders() {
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
fn isolated_directory_contracts() {
    if !in_config_subprocess(
        "QUIVIT_DIRECTORY_BASELINE_CHILD",
        |root| serde_json::json!({"frontend_data":{"library_path":root.join("Library")}}),
    ) {
        return;
    }
    let root = crate::config::override_config_dir().unwrap();
    let library = root.join("Library");
    let ordinary = root.join("ordinary");
    fs::create_dir(&ordinary).unwrap();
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
