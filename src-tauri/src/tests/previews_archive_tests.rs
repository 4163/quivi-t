use super::*;
use crate::models::FileEntry;

fn entry(name: &str) -> FileEntry {
    FileEntry::new_archive_entry(
        name.to_string(),
        name.to_string(),
        String::new(),
        String::new(),
        0,
    )
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn archive_with_entries(names: &[&str]) -> ArchivePreview {
    ArchivePreview::from_listed(
        PathBuf::from(r"C:\sample\book.cbz"),
        names.iter().map(|n| entry(n)).collect(),
        "book.cbz".into(),
    )
}

#[test]
fn build_tree_empty_has_only_root() {
    let nodes = build_tree(Vec::new());
    assert_eq!(nodes.len(), 1);
    assert!(nodes[0].label.is_empty());
    assert!(nodes[0].path.is_empty());
    assert!(!nodes[0].is_file);
    assert!(nodes[0].expanded);
    assert!(nodes[0].children.is_empty());
}

#[test]
fn build_tree_normalizes_separators_skips_empty_and_dedups_folders() {
    let nodes = build_tree(vec![
        entry(""),
        entry("///"),
        entry(r"ch2\page10.png"),
        entry("ch2/page2.png"),
        entry("/ch1//sub/page1.png"),
        entry("ch2/sub/page1.png"),
        entry("cover.jpg"),
    ]);

    let root_labels: Vec<&str> = nodes[0]
        .children
        .iter()
        .map(|&id| nodes[id].label.as_str())
        .collect();
    // Current live behavior sorts files before folders (right.is_file.cmp(&left.is_file)),
    // naturally ordered within each group.
    assert_eq!(root_labels, vec!["cover.jpg", "ch1", "ch2"]);

    let ch2_id = nodes[0].children[2];
    assert!(!nodes[ch2_id].is_file);
    assert_eq!(nodes[ch2_id].path, "ch2");
    assert!(nodes[ch2_id].expanded);

    let ch2_children: Vec<(&str, bool)> = nodes[ch2_id]
        .children
        .iter()
        .map(|&id| (nodes[id].label.as_str(), nodes[id].is_file))
        .collect();
    assert_eq!(
        ch2_children,
        vec![
            ("page2.png", true),
            ("page10.png", true),
            ("sub", false),
        ]
    );

    // Distinct parent folders must not share the same `sub` node id.
    let ch1_id = nodes[0].children[1];
    assert_ne!(nodes[ch1_id].children[0], nodes[ch2_id].children[2]);

    let page10_id = nodes[ch2_id].children[1];
    assert_eq!(nodes[page10_id].path, "ch2/page10.png");
}

#[test]
fn sort_tree_matches_live_file_before_folder_natural_order() {
    let mut nodes = vec![
        TreeNode {
            label: String::new(),
            path: String::new(),
            is_file: false,
            children: vec![1, 2, 3, 4],
            expanded: true,
        },
        TreeNode {
            label: "item10.png".into(),
            path: "item10.png".into(),
            is_file: true,
            children: Vec::new(),
            expanded: false,
        },
        TreeNode {
            label: "dir10".into(),
            path: "dir10".into(),
            is_file: false,
            children: vec![5, 6],
            expanded: true,
        },
        TreeNode {
            label: "item2.png".into(),
            path: "item2.png".into(),
            is_file: true,
            children: Vec::new(),
            expanded: false,
        },
        TreeNode {
            label: "dir2".into(),
            path: "dir2".into(),
            is_file: false,
            children: Vec::new(),
            expanded: true,
        },
        TreeNode {
            label: "p10.png".into(),
            path: "dir10/p10.png".into(),
            is_file: true,
            children: Vec::new(),
            expanded: false,
        },
        TreeNode {
            label: "p2.png".into(),
            path: "dir10/p2.png".into(),
            is_file: true,
            children: Vec::new(),
            expanded: false,
        },
    ];

    sort_tree(&mut nodes, 0);

    let root_labels: Vec<&str> = nodes[0]
        .children
        .iter()
        .map(|&id| nodes[id].label.as_str())
        .collect();
    assert_eq!(root_labels, vec!["item2.png", "item10.png", "dir2", "dir10"]);

    let nested_labels: Vec<&str> = nodes[2]
        .children
        .iter()
        .map(|&id| nodes[id].label.as_str())
        .collect();
    assert_eq!(nested_labels, vec!["p2.png", "p10.png"]);
}

#[test]
fn archive_preview_expand_collapse_and_activate() {
    let mut archive = archive_with_entries(&["ch1/a.png", "ch1/b.png", "z.png"]);
    assert_eq!(archive.target_archive_path(), Path::new(r"C:\sample\book.cbz"));
    assert_eq!(archive.visible_rows().len(), 4);

    let z_id = archive.nodes[0].children[0];
    let ch1_id = archive.nodes[0].children[1];
    let file_id = archive.nodes[ch1_id].children[0];

    // Depth values match tree nesting (live sort places root file z.png before folder ch1).
    assert_eq!(archive.visible_rows()[0], (z_id, 0));
    assert_eq!(archive.visible_rows()[1], (ch1_id, 0));
    assert_eq!(archive.visible_rows()[2], (file_id, 1));

    // Collapsing folder hides its descendants.
    archive.set_expanded(ch1_id, false);
    assert!(!archive.nodes[ch1_id].expanded);
    assert_eq!(archive.visible_rows().len(), 2);

    // Repeating same state or targeting file / invalid id is a no-op.
    archive.set_expanded(ch1_id, false);
    archive.set_expanded(file_id, true);
    archive.set_expanded(999, false);
    assert_eq!(archive.visible_rows().len(), 2);

    // Activate selects and toggles folder expansion.
    archive.activate(ch1_id);
    assert_eq!(archive.selected, Some(ch1_id));
    assert!(archive.nodes[ch1_id].expanded);
    assert_eq!(archive.visible_rows().len(), 4);

    // Activate on file selects it without changing visible rows.
    archive.activate(file_id);
    assert_eq!(archive.selected, Some(file_id));
    assert_eq!(archive.visible_rows().len(), 4);

    // Activate out of bounds leaves selection intact.
    archive.activate(999);
    assert_eq!(archive.selected, Some(file_id));
}

#[test]
fn archive_preview_move_selection_clamps_and_scrolls() {
    let mut empty = archive_with_entries(&[]);
    empty.move_selection(1, 5);
    assert_eq!(empty.selected, None);
    assert_eq!(empty.scroll, 0);

    let mut archive = archive_with_entries(&["1.png", "2.png", "3.png", "4.png", "5.png"]);
    let rows: Vec<usize> = archive.visible_rows().iter().map(|&(id, _)| id).collect();

    archive.move_selection(0, 3);
    assert_eq!(archive.selected, Some(rows[0]));
    assert_eq!(archive.scroll, 0);

    archive.move_selection(3, 3);
    assert_eq!(archive.selected, Some(rows[3]));
    assert_eq!(archive.scroll, 1);

    archive.move_selection(100, 3);
    assert_eq!(archive.selected, Some(rows[4]));
    assert_eq!(archive.scroll, 2);

    archive.move_selection(-3, 3);
    assert_eq!(archive.selected, Some(rows[1]));
    assert_eq!(archive.scroll, 1);

    archive.move_selection(-100, 3);
    assert_eq!(archive.selected, Some(rows[0]));
    assert_eq!(archive.scroll, 0);

    // visible_count == 0 keeps selection valid without underflow.
    archive.move_selection(2, 0);
    assert_eq!(archive.selected, Some(rows[2]));
}

#[test]
fn compute_scrollbar_boundaries_and_geometry() {
    let client = rect(0, 0, 300, HEADER_HEIGHT + ROW_HEIGHT * 10);
    assert_eq!(visible_row_count(client), 10);
    assert!(compute_scrollbar(client, 10, 0).is_none());
    assert!(compute_scrollbar(client, 5, 0).is_none());

    // Zero visible rows returns None.
    let short = rect(0, 0, 300, HEADER_HEIGHT + 10);
    assert!(compute_scrollbar(short, 5, 0).is_none());

    // Height below 50px threshold returns None even when overflowing.
    let tiny = rect(0, 0, 300, HEADER_HEIGHT + ROW_HEIGHT * 2);
    assert_eq!(visible_row_count(tiny), 2);
    assert!(compute_scrollbar(tiny, 20, 0).is_none());

    // Track height < 20 returns None.
    let cramped = rect(0, 0, 300, HEADER_HEIGHT + 54);
    assert!(compute_scrollbar(cramped, 20, 0).is_none());

    let sb_top = compute_scrollbar(client, 20, 0).unwrap();
    assert_eq!(sb_top.max_scroll, 10);
    assert_eq!(sb_top.thumb.top, sb_top.track.top);
    assert!(sb_top.thumb_height >= 20 && sb_top.thumb_height <= sb_top.track_height);
    assert_eq!(sb_top.up_btn.right, client.right - 2);
    assert_eq!(sb_top.down_btn.bottom, client.bottom - 2);

    // Huge row count clamps thumb to minimum 20px.
    let sb_huge = compute_scrollbar(client, 10_000, 0).unwrap();
    assert_eq!(sb_huge.thumb_height, 20);

    // Scroll beyond max clamps thumb cleanly to track bottom.
    let sb_end = compute_scrollbar(client, 20, 999).unwrap();
    assert_eq!(sb_end.thumb.bottom, sb_end.track.bottom);
    assert!(sb_end.thumb.top > sb_top.thumb.top);
}

#[test]
fn hit_test_archive_covers_bounds_scrollbar_and_chevron() {
    let mut archive = archive_with_entries(&[
        "folder/a.png",
        "folder/b.png",
        "c.png",
        "d.png",
        "e.png",
        "f.png",
    ]);
    let client = rect(0, 0, 300, HEADER_HEIGHT + ROW_HEIGHT * 4);
    let sb = compute_scrollbar(client, archive.visible_rows().len(), archive.scroll).unwrap();

    // Outside content bounds.
    assert!(hit_test_archive(&archive, client, Some(&sb), 10, HEADER_HEIGHT - 1).is_none());
    assert!(hit_test_archive(&archive, client, Some(&sb), 10, client.bottom).is_none());
    assert!(hit_test_archive(&archive, client, Some(&sb), -1, HEADER_HEIGHT + 5).is_none());
    assert!(hit_test_archive(&archive, client, Some(&sb), 300, HEADER_HEIGHT + 5).is_none());

    // Scrollbar hits including 2px left tolerance.
    let sb_x = sb.track.left - 2;
    assert!(matches!(
        hit_test_archive(&archive, client, Some(&sb), sb_x, sb.up_btn.top),
        Some(ArchiveHit::Scrollbar(ScrollbarPart::UpArrow))
    ));
    assert!(matches!(
        hit_test_archive(&archive, client, Some(&sb), sb.track.left, sb.down_btn.bottom),
        Some(ArchiveHit::Scrollbar(ScrollbarPart::DownArrow))
    ));
    assert!(matches!(
        hit_test_archive(&archive, client, Some(&sb), sb.track.left, sb.thumb.top),
        Some(ArchiveHit::Scrollbar(ScrollbarPart::Thumb))
    ));
    assert!(matches!(
        hit_test_archive(&archive, client, Some(&sb), sb.track.left, sb.track.bottom),
        Some(ArchiveHit::Scrollbar(ScrollbarPart::Track))
    ));

    let folder_id = *archive.nodes[0]
        .children
        .iter()
        .find(|&&id| !archive.nodes[id].is_file)
        .expect("expected folder node");
    let file_in_folder_id = archive.nodes[folder_id].children[0];
    let folder_row = archive
        .visible_rows()
        .iter()
        .position(|&(id, _)| id == folder_id)
        .expect("folder visible");
    let first_root_file_id = archive.visible_rows()[0].0;
    let folder_indent = row_indent_x(client, 0);
    let file_indent = row_indent_x(client, 1);

    // At scroll 0, root file is at row 0 and never reports a chevron hit.
    assert!(matches!(
        hit_test_archive(&archive, client, Some(&sb), folder_indent, HEADER_HEIGHT + 1),
        Some(ArchiveHit::Row { node_id, chevron: false }) if node_id == first_root_file_id
    ));

    // Scroll to the folder row to test chevron zone, label zone, and nested file row.
    archive.scroll = folder_row;
    assert!(matches!(
        hit_test_archive(&archive, client, Some(&sb), folder_indent, HEADER_HEIGHT + 1),
        Some(ArchiveHit::Row { node_id, chevron: true }) if node_id == folder_id
    ));
    assert!(matches!(
        hit_test_archive(
            &archive,
            client,
            Some(&sb),
            folder_indent + CHEVRON_WIDTH,
            HEADER_HEIGHT + 1
        ),
        Some(ArchiveHit::Row { node_id, chevron: false }) if node_id == folder_id
    ));
    assert!(matches!(
        hit_test_archive(
            &archive,
            client,
            Some(&sb),
            file_indent,
            HEADER_HEIGHT + ROW_HEIGHT + 1
        ),
        Some(ArchiveHit::Row { node_id, chevron: false }) if node_id == file_in_folder_id
    ));

    // Advancing scroll shifts row 0 to the nested file.
    archive.scroll = folder_row + 1;
    assert!(matches!(
        hit_test_archive(&archive, client, None, 20, HEADER_HEIGHT + 1),
        Some(ArchiveHit::Row { node_id, .. }) if node_id == file_in_folder_id
    ));

    // Past the last row returns None.
    let tall = rect(0, 0, 300, HEADER_HEIGHT + ROW_HEIGHT * 20);
    assert!(hit_test_archive(&archive, tall, None, 20, HEADER_HEIGHT + ROW_HEIGHT * 10).is_none());
}

#[test]
fn parse_icon_path_handles_quotes_indices_and_empty() {
    assert_eq!(parse_icon_path(""), None);
    assert_eq!(parse_icon_path("   \t  "), None);
    assert_eq!(parse_icon_path(r#""C:\Icons\cbz.ico",0"#), Some(PathBuf::from(r"C:\Icons\cbz.ico")));
    assert_eq!(parse_icon_path(r#"  "C:\Icons\my app.exe" , -101 "#), Some(PathBuf::from(r"C:\Icons\my app.exe")));
    assert_eq!(parse_icon_path(r"C:\Icons\zip.ico,0"), Some(PathBuf::from(r"C:\Icons\zip.ico")));
    assert_eq!(parse_icon_path(r"  C:\Icons\plain.ico  "), Some(PathBuf::from(r"C:\Icons\plain.ico")));
    assert_eq!(parse_icon_path(r#"""",0"#), None);
    assert_eq!(parse_icon_path(",0"), None);
}

#[test]
fn theme_and_color_helpers_respect_luminance_threshold() {
    assert_eq!(color(0x11, 0x22, 0x33), COLORREF(0x00_33_22_11));
    assert!(is_dark_color(color(0, 0, 0)));
    assert!(!is_dark_color(color(255, 255, 255)));
    assert!(is_dark_color(color(127, 128, 128)));
    assert!(!is_dark_color(color(128, 128, 128)));

    let dark = Theme::from_dark(true);
    let light = Theme::from_dark(false);
    assert!(is_dark_color(dark.surface));
    assert!(!is_dark_color(dark.text));
    assert!(!is_dark_color(light.surface));
    assert!(is_dark_color(light.text));

    // A dark background always produces a dark surface and rejects dark text overrides.
    let dark_bg = color(10, 10, 10);
    let rejected_text = color(20, 20, 20);
    let accepted_text = color(245, 220, 200);
    let t_rejected = Theme::for_preview(Some(dark_bg), Some(rejected_text));
    assert!(is_dark_color(t_rejected.surface));
    assert!(!is_dark_color(t_rejected.text));
    assert_ne!(t_rejected.text, rejected_text);

    let t_accepted = Theme::for_preview(Some(dark_bg), Some(accepted_text));
    assert_eq!(t_accepted.text, accepted_text);
}

#[test]
fn preview_source_classifies_archives_images_and_unsupported() {
    assert!(matches!(preview_source(Path::new("book.cbz")), Materialized::List(_)));
    assert!(matches!(preview_source(Path::new("pack.ZIP")), Materialized::List(_)));
    assert!(matches!(preview_source(Path::new("anim.webp")), Materialized::Image(_, MediaKind::Raster("image/webp"))));
    assert!(matches!(preview_source(Path::new("vec.svg")), Materialized::Image(_, MediaKind::Svg)));
    assert!(matches!(preview_source(Path::new("app.ico")), Materialized::Image(_, MediaKind::Ico)));
    assert!(matches!(preview_source(Path::new("photo.png")), Materialized::NotArchive));
    assert!(matches!(preview_source(Path::new("no_extension")), Materialized::NotArchive));
}

#[test]
fn rect_equal_checks_all_edges() {
    let base = rect(1, 2, 30, 40);
    assert!(rect_equal(base, rect(1, 2, 30, 40)));
    assert!(!rect_equal(base, rect(0, 2, 30, 40)));
    assert!(!rect_equal(base, rect(1, 3, 30, 40)));
    assert!(!rect_equal(base, rect(1, 2, 31, 40)));
    assert!(!rect_equal(base, rect(1, 2, 30, 41)));
}
