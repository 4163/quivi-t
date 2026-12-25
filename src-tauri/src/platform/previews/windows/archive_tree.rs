use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use windows::Win32::Foundation::RECT;

pub(super) const HEADER_HEIGHT: i32 = 150;
pub(super) const ROW_HEIGHT: i32 = 24;
pub(super) const MARGIN_LEFT: i32 = 8;
pub(super) const INDENT_WIDTH: i32 = 16;
pub(super) const CHEVRON_WIDTH: i32 = 16;
pub(super) const ICON_SIZE: i32 = 16;
pub(super) const LARGE_ICON_SIZE: i32 = 96;
pub(super) const ICON_TEXT_GAP: i32 = 6;
pub(super) const SCROLLBAR_WIDTH: i32 = 12;
pub(super) const ARROW_BUTTON_HEIGHT: i32 = 14;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollbarPart {
    UpArrow,
    DownArrow,
    Thumb,
    Track,
}

pub(super) struct TreeNode {
    pub label: String,
    pub label_wide: Vec<u16>,
    pub path: String,
    pub is_file: bool,
    pub children: Vec<usize>,
    pub expanded: bool,
}

impl TreeNode {
    pub(super) fn new(label: String, path: String, is_file: bool, expanded: bool) -> Self {
        let label_wide = label.encode_utf16().collect();
        Self {
            label,
            label_wide,
            path,
            is_file,
            children: Vec::new(),
            expanded,
        }
    }
}

pub(super) struct ArchivePreview {
    pub path: PathBuf,
    pub nodes: Vec<TreeNode>,
    pub rows: Vec<(usize, usize)>,
    pub selected: Option<usize>,
    pub scroll: usize,
    pub display_name: String,
}

impl ArchivePreview {
    pub(super) fn from_listed(
        path: PathBuf,
        files: Vec<crate::models::FileEntry>,
        display_name: String,
    ) -> Self {
        let nodes = build_tree(files);
        let mut rows = Vec::with_capacity(nodes.len().saturating_sub(1));
        append_visible_rows(&nodes, 0, 0, &mut rows);
        Self {
            path,
            nodes,
            rows,
            selected: None,
            scroll: 0,
            display_name,
        }
    }

    pub(super) fn target_archive_path(&self) -> &Path {
        &self.path
    }

    pub(super) fn visible_rows(&self) -> &[(usize, usize)] {
        &self.rows
    }

    pub(super) fn set_expanded(&mut self, node_id: usize, expanded: bool) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        if node.is_file || node.expanded == expanded {
            return;
        }
        node.expanded = expanded;
        self.rows.clear();
        append_visible_rows(&self.nodes, 0, 0, &mut self.rows);
    }

    pub(super) fn activate(&mut self, node_id: usize) {
        let Some(node) = self.nodes.get(node_id) else {
            return;
        };
        self.selected = Some(node_id);
        self.set_expanded(node_id, !node.expanded);
    }

    pub(super) fn move_selection(&mut self, offset: isize, visible_count: usize) {
        let rows = self.visible_rows();
        if rows.is_empty() {
            return;
        }
        let current = self
            .selected
            .and_then(|selected| rows.iter().position(|(id, _)| *id == selected))
            .unwrap_or(0) as isize;
        let next = (current + offset).clamp(0, rows.len() as isize - 1) as usize;
        self.selected = Some(rows[next].0);

        if next < self.scroll {
            self.scroll = next;
        } else if visible_count > 0 && next >= self.scroll + visible_count {
            self.scroll = next + 1 - visible_count;
        }
    }
}

pub(super) fn build_tree(files: Vec<crate::models::FileEntry>) -> Vec<TreeNode> {
    let mut nodes = vec![TreeNode::new(String::new(), String::new(), false, true)];
    let mut folders: HashMap<(usize, String), usize> = HashMap::new();

    for file in files {
        let normalized = file.name.replace('\\', "/");
        let parts: Vec<&str> = normalized
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        if parts.is_empty() {
            continue;
        }
        let mut parent = 0;
        let mut folder_path = String::new();
        for part in &parts[..parts.len() - 1] {
            if !folder_path.is_empty() {
                folder_path.push('/');
            }
            folder_path.push_str(part);
            let key = (parent, (*part).to_string());
            parent = if let Some(existing) = folders.get(&key) {
                *existing
            } else {
                let id = nodes.len();
                nodes.push(TreeNode::new(
                    (*part).to_string(),
                    folder_path.clone(),
                    false,
                    true,
                ));
                nodes[parent].children.push(id);
                folders.insert(key, id);
                id
            };
        }
        let id = nodes.len();
        nodes.push(TreeNode::new(
            parts.last().unwrap().to_string(),
            normalized,
            true,
            false,
        ));
        nodes[parent].children.push(id);
    }

    sort_tree(&mut nodes, 0);
    nodes
}

pub(super) fn sort_tree(nodes: &mut [TreeNode], node_id: usize) {
    let mut children = std::mem::take(&mut nodes[node_id].children);
    children.sort_by(|left, right| {
        let left_node = &nodes[*left];
        let right_node = &nodes[*right];
        right_node
            .is_file
            .cmp(&left_node.is_file)
            .then_with(|| natord::compare(&left_node.label, &right_node.label))
    });
    for &child in &children {
        sort_tree(nodes, child);
    }
    nodes[node_id].children = children;
}

fn append_visible_rows(
    nodes: &[TreeNode],
    node_id: usize,
    depth: usize,
    rows: &mut Vec<(usize, usize)>,
) {
    for child in &nodes[node_id].children {
        rows.push((*child, depth));
        if !nodes[*child].is_file && nodes[*child].expanded {
            append_visible_rows(nodes, *child, depth + 1, rows);
        }
    }
}

pub(super) struct ScrollbarGeometry {
    pub up_btn: RECT,
    pub down_btn: RECT,
    pub track: RECT,
    pub thumb: RECT,
    pub max_scroll: usize,
    pub track_height: i32,
    pub thumb_height: i32,
}

pub(super) enum ArchiveHit {
    Row { node_id: usize, chevron: bool },
    Scrollbar(ScrollbarPart),
}

pub(super) fn visible_row_count(client: RECT) -> usize {
    ((client.bottom - client.top - HEADER_HEIGHT).max(0) / ROW_HEIGHT) as usize
}

pub(super) fn row_indent_x(client: RECT, depth: usize) -> i32 {
    client.left + MARGIN_LEFT + depth as i32 * INDENT_WIDTH
}

pub(super) fn hit_test_archive(
    archive: &ArchivePreview,
    client: RECT,
    scrollbar: Option<&ScrollbarGeometry>,
    x: i32,
    y: i32,
) -> Option<ArchiveHit> {
    let content_top = client.top + HEADER_HEIGHT;
    if x < client.left || x >= client.right || y < content_top || y >= client.bottom {
        return None;
    }
    if let Some(sb) = scrollbar {
        if x >= sb.track.left - 2 {
            let part = if y >= sb.up_btn.top && y <= sb.up_btn.bottom {
                ScrollbarPart::UpArrow
            } else if y >= sb.down_btn.top && y <= sb.down_btn.bottom {
                ScrollbarPart::DownArrow
            } else if y >= sb.thumb.top && y <= sb.thumb.bottom {
                ScrollbarPart::Thumb
            } else {
                ScrollbarPart::Track
            };
            return Some(ArchiveHit::Scrollbar(part));
        }
    }

    let row = archive.scroll + ((y - content_top) / ROW_HEIGHT) as usize;
    let &(node_id, depth) = archive.visible_rows().get(row)?;
    let node = &archive.nodes[node_id];
    let indent_x = row_indent_x(client, depth);
    let chevron = !node.is_file
        && !node.children.is_empty()
        && x >= indent_x
        && x < indent_x + CHEVRON_WIDTH;
    Some(ArchiveHit::Row { node_id, chevron })
}

pub(super) fn compute_scrollbar(
    client: RECT,
    total_rows: usize,
    scroll: usize,
) -> Option<ScrollbarGeometry> {
    let visible_count = visible_row_count(client);
    if total_rows <= visible_count || visible_count == 0 {
        return None;
    }
    let sb_left = client.right - SCROLLBAR_WIDTH - 2;
    let sb_right = client.right - 2;
    let sb_top = client.top + HEADER_HEIGHT + 2;
    let sb_bottom = client.bottom - 2;
    let total_height = (sb_bottom - sb_top).max(0);
    if total_height < 50 {
        return None;
    }
    let up_btn = RECT {
        left: sb_left,
        top: sb_top,
        right: sb_right,
        bottom: sb_top + ARROW_BUTTON_HEIGHT,
    };
    let down_btn = RECT {
        left: sb_left,
        top: sb_bottom - ARROW_BUTTON_HEIGHT,
        right: sb_right,
        bottom: sb_bottom,
    };
    let track = RECT {
        left: sb_left,
        top: up_btn.bottom + 2,
        right: sb_right,
        bottom: down_btn.top - 2,
    };
    let track_height = (track.bottom - track.top).max(0);
    if track_height < 20 {
        return None;
    }
    let max_scroll = total_rows.saturating_sub(visible_count);
    let thumb_height = ((track_height as f64 * visible_count as f64 / total_rows as f64) as i32)
        .clamp(20, track_height);
    let travel = (track_height - thumb_height).max(0);
    let thumb_top = if max_scroll > 0 {
        track.top + ((scroll.min(max_scroll) as f64 / max_scroll as f64) * travel as f64) as i32
    } else {
        track.top
    };
    let thumb = RECT {
        left: track.left,
        top: thumb_top,
        right: track.right,
        bottom: thumb_top + thumb_height,
    };
    Some(ScrollbarGeometry {
        up_btn,
        down_btn,
        track,
        thumb,
        max_scroll,
        track_height,
        thumb_height,
    })
}
