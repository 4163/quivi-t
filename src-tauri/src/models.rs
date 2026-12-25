use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub ext: String,
    pub date: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    #[serde(default)]
    pub size: u64,
}

impl FileEntry {
    #[inline(always)]
    pub fn new_file(
        name: String,
        path: String,
        ext: String,
        date: String,
        is_hidden: bool,
        size: u64,
    ) -> Self {
        Self {
            name,
            path,
            ext,
            date,
            is_dir: false,
            is_hidden,
            size,
        }
    }

    #[inline(always)]
    pub fn new_directory(name: String, path: String, date: String, is_hidden: bool) -> Self {
        Self {
            name,
            path,
            ext: String::new(),
            date,
            is_dir: true,
            is_hidden,
            size: 0,
        }
    }

    #[inline(always)]
    pub fn new_archive_entry(
        name: String,
        path: String,
        ext: String,
        date: String,
        size: u64,
    ) -> Self {
        Self {
            name,
            path,
            ext,
            date,
            is_dir: false,
            is_hidden: false,
            size,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectoryReadResult {
    pub files: Vec<FileEntry>,
    pub initial_index: usize,
    pub target_filename: String,
    pub directory: String,
    pub parent_directory: Option<String>,
    #[serde(default)]
    pub has_gallery_sidecar: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectoryMetadataResult {
    pub meta_path: String,
    pub content: String,
    pub dir_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveEncryptionStatus {
    None,
    PasswordRequired,
    PasswordIncorrect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchiveReadResult {
    pub files: Vec<FileEntry>,
    pub archive_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption: Option<ArchiveEncryptionStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormatStatus {
    pub ext: String,
    pub name: String,
    pub icon: String,
    pub category: String,
    pub registered: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimationInfo {
    pub is_animated: bool,
    pub loop_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionEntry {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TempArchiveOrigin {
    pub archive_path: String,
    pub entry_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IcoSize {
    pub width: u32,
    pub height: u32,
    pub data_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryNode {
    pub name: String,
    pub path: String,
    pub title: Option<String>,
    pub date: String,
    pub created_millis: u64,
    pub is_dir: bool,
    pub is_gallery: bool,
    #[serde(default)]
    pub size: u64,
    pub image_count: usize,
    pub children: Vec<LibraryNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryProviderEntry {
    pub name: String,
    pub path: String,
    pub nodes: Vec<LibraryNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryMoveResult {
    pub old_path: String,
    pub library_path: String,
    pub cleanup_warning: Option<String>,
    pub watcher_warning: Option<String>,
}

/// Effective settings folder and how it is laid out. Shown in Options so the
/// readout always names the folder this run actually uses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveConfigInfo {
    pub dir: String,
    pub mode: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DropEvent {
    pub phase: &'static str,
    pub drop_id: Option<String>,
    pub message: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DropPayload {
    Path {
        path: String,
    },
    Url {
        url: String,
    },
    Capture {
        #[serde(rename = "svgText")]
        svg_text: Option<String>,
    },
}
