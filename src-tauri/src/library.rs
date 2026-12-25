use crate::config::{self, AppConfig, LIBRARY_PATH_KEY, RETIRED_LIBRARY_PATHS_KEY};
use crate::formats::is_image_ext;
use crate::models::{LibraryMoveResult, LibraryNode, LibraryProviderEntry};
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use std::borrow::Cow;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

const LIBRARY_MOVE_LOCK_FILE: &str = ".quivit-library-move.lock";
const CONFIG_MOVE_LOCK_FILE: &str = "quivit-library-move.lock";
const STAGING_PREFIX: &str = ".quivit-library-staging-";
const RETIRED_LIBRARY_PATH_LIMIT: usize = 16;
const REMOVE_SOURCE_BACKOFF_MS: &[u64] = &[25, 50, 100, 150, 200, 250];
const RELOCATION_CANCEL_ERROR: &str =
    "Library relocation is in progress. The pending write was cancelled.";
#[cfg(windows)]
const PUBLICATION_MUTEX: &str = "Local\\QuiviT.LibraryPublication";

static MOVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static MOVE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct LibraryMoveLock {
    config_lock: PathBuf,
    library_lock: PathBuf,
    keep_library_lock: bool,
    #[cfg(windows)]
    _publication: crate::platform::process::ProcessLock,
}

impl Drop for LibraryMoveLock {
    fn drop(&mut self) {
        MOVE_IN_PROGRESS.store(false, Ordering::Release);
        if !self.keep_library_lock {
            let _ = fs::remove_file(&self.library_lock);
        }
        let _ = fs::remove_file(&self.config_lock);
    }
}

fn normalized_path(path: &Path) -> String {
    let mut value = config::display_path(path).replace('/', "\\");
    while value.ends_with('\\') && value.len() > 3 {
        value.pop();
    }
    #[cfg(windows)]
    {
        return value.to_ascii_lowercase();
    }
    #[cfg(not(windows))]
    value
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = normalized_path(path);
    let root = normalized_path(root);
    if path == root {
        return true;
    }
    let Some(rest) = path.strip_prefix(&root) else {
        return false;
    };
    root.ends_with('\\') || rest.starts_with('\\')
}

pub(crate) fn is_within_library(path: &Path) -> bool {
    let Ok(library_root) = config::configured_library_dir() else {
        return false;
    };
    path_is_within(path, &library_root)
}

fn same_path(left: &Path, right: &Path) -> bool {
    normalized_path(left) == normalized_path(right)
}

fn is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none() || path.parent().is_some_and(|parent| same_path(path, parent))
}

#[cfg(windows)]
fn is_reparse_point(path: &Path) -> Result<bool, String> {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    let metadata = fs::symlink_metadata(path)
        .map_err(|err| format!("Failed to inspect '{}': {err}", path.display()))?;
    Ok(metadata.file_type().is_symlink()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn is_reparse_point(path: &Path) -> Result<bool, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|err| format!("Failed to inspect '{}': {err}", path.display()))?;
    Ok(metadata.file_type().is_symlink())
}

fn create_lock(path: &Path, body: &str) -> Result<(), String> {
    let mut lock = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| {
            format!(
                "Library relocation is already in progress: {}",
                path.display()
            )
        })?;
    lock.write_all(body.as_bytes())
        .map_err(|err| format!("Failed to write relocation lock: {err}"))
}

impl LibraryMoveLock {
    fn acquire(source: &Path, destination: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        let publication = crate::platform::process::ProcessLock::acquire(PUBLICATION_MUTEX)?;
        let configured = fs::canonicalize(config::configured_library_dir()?)
            .map_err(|error| error.to_string())?;
        if !same_path(source, &configured) {
            return Err("Library location changed before relocation started".into());
        }
        let config_lock = config::get_config_path().with_file_name(CONFIG_MOVE_LOCK_FILE);
        let library_lock = source.join(LIBRARY_MOVE_LOCK_FILE);
        let body = format!(
            "pid={}\nsource={}\ndestination={}\n",
            std::process::id(),
            source.display(),
            destination.display()
        );

        create_lock(&config_lock, &body)?;
        if let Err(err) = create_lock(&library_lock, &body) {
            let _ = fs::remove_file(&config_lock);
            return Err(err);
        }
        MOVE_IN_PROGRESS.store(true, Ordering::Release);

        Ok(Self {
            config_lock,
            library_lock,
            keep_library_lock: false,
            #[cfg(windows)]
            _publication: publication,
        })
    }

    fn retain_library_lock(&mut self) {
        self.keep_library_lock = true;
    }
}

pub fn library_move_in_progress() -> Result<bool, String> {
    let config_lock = config::get_config_path().with_file_name(CONFIG_MOVE_LOCK_FILE);
    if config_lock.exists() {
        return Ok(true);
    }
    let library_root = config::configured_library_dir()?;
    Ok(library_root.join(LIBRARY_MOVE_LOCK_FILE).exists())
}

pub fn library_write_scope(path: &Path) -> Result<Option<PathBuf>, String> {
    let library_root = config::configured_library_dir()?;
    Ok(path_is_within(path, &library_root).then_some(library_root))
}

pub(crate) fn ensure_relocation_inactive_in_process() -> Result<(), String> {
    if MOVE_IN_PROGRESS.load(Ordering::Acquire) {
        return Err(RELOCATION_CANCEL_ERROR.into());
    }
    Ok(())
}

pub fn ensure_library_root_writable(library_root: &Path) -> Result<(), String> {
    let config_lock = config::get_config_path().with_file_name(CONFIG_MOVE_LOCK_FILE);
    if config_lock.exists() || library_root.join(LIBRARY_MOVE_LOCK_FILE).exists() {
        return Err(RELOCATION_CANCEL_ERROR.into());
    }
    Ok(())
}

fn relocation_lock_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    loop {
        if current.join(LIBRARY_MOVE_LOCK_FILE).exists() {
            return Some(current);
        }
        let parent = current.parent()?.to_path_buf();
        if same_path(&current, &parent) {
            return None;
        }
        current = parent;
    }
}

pub(crate) fn ensure_library_write_allowed_scoped(path: &Path) -> Result<Option<PathBuf>, String> {
    // The active root is always writable while no move is in flight. Resolve
    // it first so a stale retired entry can never lock out the Library: the
    // retired list is append-only history, and previous roots may coincide
    // with the current one after a move back to a prior location.
    if let Some(library_root) = library_write_scope(path)? {
        ensure_library_root_writable(&library_root)?;
        return Ok(Some(library_root));
    }
    let is_retired_path = config::retired_library_paths()
        .iter()
        .any(|retired| path_is_within(path, retired));
    if is_retired_path {
        return Err("This Library location was retired by a live move. Reload QuiviT before downloading or changing its files.".into());
    }
    if relocation_lock_ancestor(path).is_some() {
        return Err(RELOCATION_CANCEL_ERROR.into());
    }
    Ok(None)
}

pub fn ensure_library_write_allowed(path: &Path) -> Result<(), String> {
    ensure_library_write_allowed_scoped(path).map(|_| ())
}

#[derive(Debug)]
pub(crate) enum CapturePublishError {
    Retryable(String),
    Failed(String),
}

impl CapturePublishError {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Retryable(_))
    }
}

impl From<String> for CapturePublishError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for CapturePublishError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

impl fmt::Display for CapturePublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Retryable(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

pub(crate) fn publish_captured_image(
    image: &crate::image_import::PreparedImage,
    cancelled: &AtomicBool,
) -> Result<String, CapturePublishError> {
    #[cfg(windows)]
    let _publication = crate::platform::process::ProcessLock::acquire(PUBLICATION_MUTEX)?;
    let root = config::configured_library_dir()?;
    ensure_library_root_writable(&root).map_err(CapturePublishError::Retryable)?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    if is_reparse_point(&root)? {
        return Err("The Library cannot be a reparse point".into());
    }
    let misc = root.join("Misc");
    if misc.exists() && is_reparse_point(&misc)? {
        return Err("Misc cannot be a reparse point".into());
    }
    fs::create_dir_all(&misc).map_err(|e| e.to_string())?;
    let dest = misc.join(&image.filename);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let pending = misc.join(format!(
        ".{}.{}.{nonce}.tmp",
        image.filename,
        std::process::id()
    ));
    if cancelled.load(Ordering::SeqCst) {
        return Err("Drop cancelled".into());
    }
    if dest.exists() {
        if is_reparse_point(&dest)? || crate::image_import::file_hash(&dest)? != image.hash {
            return Err("A different file already exists at the capture destination".into());
        }
        return Ok(dest.to_string_lossy().into_owned());
    }
    let result = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)
            .map_err(|e| e.to_string())?;
        let mut input = File::open(&image.path).map_err(|e| e.to_string())?;
        std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        if cancelled.load(Ordering::SeqCst) {
            return Err("Drop cancelled".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let source: Vec<u16> = pending.as_os_str().encode_wide().chain(Some(0)).collect();
            let target: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
            // MoveFileW refuses replacement and also works on FAT/exFAT Libraries.
            unsafe {
                windows::Win32::Storage::FileSystem::MoveFileW(
                    windows::core::PCWSTR(source.as_ptr()),
                    windows::core::PCWSTR(target.as_ptr()),
                )
            }
            .map_err(|e| format!("Failed to publish dropped image: {e}"))?;
        }
        #[cfg(not(windows))]
        fs::hard_link(&pending, &dest)
            .map_err(|e| format!("Failed to publish dropped image: {e}"))?;
        Ok(dest.to_string_lossy().into_owned())
    })();
    let _ = fs::remove_file(&pending);
    result.map_err(CapturePublishError::Failed)
}

#[cfg(windows)]
fn cleanup_capture_staging(misc: &Path) {
    let Ok(entries) = fs::read_dir(misc) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(body) = name
            .strip_prefix(".drop-")
            .and_then(|s| s.strip_suffix(".tmp"))
        else {
            continue;
        };
        let parts: Vec<_> = body.split('.').collect();
        if !(3..=4).contains(&parts.len())
            || parts[0].len() != 64
            || !parts[0].bytes().all(|byte| byte.is_ascii_hexdigit())
            || !matches!(
                parts[1],
                "png" | "jpg" | "gif" | "webp" | "bmp" | "ico" | "avif" | "svg" | "tiff"
            )
            || (parts.len() == 4 && parts[3].parse::<u128>().is_err())
        {
            continue;
        }
        let Ok(pid) = parts[2].parse::<u32>() else {
            continue;
        };
        if pid != std::process::id() && !crate::platform::process::is_running(pid) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(windows)]
pub(crate) fn cleanup_abandoned_captures() -> Result<(), String> {
    let _publication = crate::platform::process::ProcessLock::acquire(PUBLICATION_MUTEX)?;
    let root = config::configured_library_dir()?;
    let misc = root.join("Misc");
    if root.is_dir() && !is_reparse_point(&root)? && misc.is_dir() && !is_reparse_point(&misc)? {
        cleanup_capture_staging(&misc);
    }
    Ok(())
}

pub(crate) fn read_library_tree() -> Result<Vec<LibraryProviderEntry>, String> {
    let lib_dir = config::configured_library_dir()?;
    if !lib_dir.is_dir() {
        return Ok(Vec::new());
    }

    let provider_entries = fs::read_dir(&lib_dir).map_err(|e| e.to_string())?;
    let mut providers = Vec::new();

    for entry in provider_entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }

        let provider_path = entry.path();
        let provider_name = provider_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        if provider_name.is_empty() {
            continue;
        }
        let nodes = read_library_nodes(&provider_path);

        providers.push(LibraryProviderEntry {
            name: provider_name,
            path: provider_path.to_string_lossy().into_owned(),
            nodes,
        });
    }

    providers.sort_by(|a, b| natord::compare(&a.name, &b.name));
    Ok(providers)
}

pub(crate) fn read_library_nodes(dir: &Path) -> Vec<LibraryNode> {
    let mut nodes = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return nodes;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = match path.file_name().and_then(|part| part.to_str()) {
            Some(name) if !name.is_empty() && name != "gallery.json" => name.to_string(),
            _ => continue,
        };
        let is_dir = file_type.is_dir();
        let is_file = file_type.is_file();
        if !is_dir && !is_file {
            continue;
        }
        if is_file
            && !path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| is_image_ext(ext) || ext.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }

        let metadata = entry.metadata().ok();
        let created_millis = metadata
            .as_ref()
            .and_then(|metadata| metadata.created().or_else(|_| metadata.modified()).ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        let date = if created_millis > 0 {
            created_millis.to_string()
        } else {
            String::new()
        };

        let (title, image_count, is_gallery) = if is_dir {
            read_gallery_metadata(&path)
        } else {
            (None, 0, false)
        };
        if is_dir && !is_gallery {
            continue;
        }

        nodes.push(LibraryNode {
            name,
            path: path.to_string_lossy().into_owned(),
            title,
            date,
            created_millis,
            is_dir,
            is_gallery,
            size: if is_file {
                metadata.as_ref().map_or(0, fs::Metadata::len)
            } else {
                0
            },
            image_count,
            children: Vec::new(),
        });
    }

    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.created_millis.cmp(&b.created_millis))
            .then_with(|| natord::compare(&a.name, &b.name))
    });
    nodes
}

struct OptionalTitleField(Option<String>);

impl<'de> Deserialize<'de> for OptionalTitleField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TitleVisitor;

        impl<'de> Visitor<'de> for TitleVisitor {
            type Value = OptionalTitleField;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(OptionalTitleField(
                    (!value.is_empty()).then(|| value.to_string()),
                ))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(OptionalTitleField((!value.is_empty()).then_some(value)))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptionalTitleField(None))
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptionalTitleField(None))
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptionalTitleField(None))
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptionalTitleField(None))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptionalTitleField(None))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OptionalTitleField(None))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(OptionalTitleField(None))
            }
        }

        deserializer.deserialize_any(TitleVisitor)
    }
}

struct ImageCountField(usize);

impl<'de> Deserialize<'de> for ImageCountField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ImagesVisitor;

        impl<'de> Visitor<'de> for ImagesVisitor {
            type Value = ImageCountField;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(ImageCountField(count))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(ImageCountField(0))
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(ImageCountField(0))
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(ImageCountField(0))
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(ImageCountField(0))
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(ImageCountField(0))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ImageCountField(0))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(ImageCountField(0))
            }
        }

        deserializer.deserialize_any(ImagesVisitor)
    }
}

struct GalleryMetadata {
    title: Option<String>,
    image_count: usize,
}

impl<'de> Deserialize<'de> for GalleryMetadata {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GalleryVisitor;

        impl<'de> Visitor<'de> for GalleryVisitor {
            type Value = GalleryMetadata;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut title = None;
                let mut image_count = 0usize;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "title" => title = map.next_value::<OptionalTitleField>()?.0,
                        "images" => image_count = map.next_value::<ImageCountField>()?.0,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(GalleryMetadata { title, image_count })
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(GalleryMetadata {
                    title: None,
                    image_count: 0,
                })
            }
        }

        deserializer.deserialize_any(GalleryVisitor)
    }
}

pub(crate) fn read_gallery_metadata(path: &Path) -> (Option<String>, usize, bool) {
    let sidecar_path = path.join("gallery.json");
    if !sidecar_path.is_file() {
        return (None, 0, false);
    }
    let Ok(sidecar_text) = fs::read_to_string(sidecar_path) else {
        return (None, 0, false);
    };
    let Ok(metadata) = serde_json::from_str::<GalleryMetadata>(&sidecar_text) else {
        return (None, 0, false);
    };
    (metadata.title, metadata.image_count, true)
}

fn ensure_empty_writable_destination(source: &Path, destination: &Path) -> Result<(), String> {
    if !destination.is_absolute() {
        return Err("Library location must be an absolute path".into());
    }
    if !destination.is_dir() {
        return Err("Choose an existing empty folder for the Library".into());
    }
    if is_filesystem_root(destination) {
        return Err("The Library cannot be a drive root".into());
    }
    if is_reparse_point(destination)? {
        return Err("The Library location cannot be a symlink or reparse point".into());
    }
    if same_path(source, destination)
        || path_is_within(destination, source)
        || path_is_within(source, destination)
    {
        return Err("The new Library location cannot contain, be contained by, or equal the current Library".into());
    }
    if fs::read_dir(destination)
        .map_err(|err| format!("Failed to read Library destination: {err}"))?
        .next()
        .is_some()
    {
        return Err("Choose an empty folder for the Library. Existing files are never merged or overwritten.".into());
    }

    let probe = destination.join(format!(
        ".quivit-library-write-probe-{}-{}",
        std::process::id(),
        MOVE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    File::create(&probe)
        .map_err(|err| format!("The Library destination is not writable: {err}"))?;
    fs::remove_file(&probe)
        .map_err(|err| format!("Failed to remove Library write probe: {err}"))?;
    Ok(())
}

#[derive(Clone)]
struct CopiedFile {
    relative_path: PathBuf,
    bytes: u64,
}

fn copy_library_tree(
    source_root: &Path,
    current_source: &Path,
    destination: &Path,
    files: &mut Vec<CopiedFile>,
) -> Result<(), String> {
    for entry in fs::read_dir(current_source)
        .map_err(|err| format!("Failed to read Library source: {err}"))?
    {
        let entry = entry.map_err(|err| format!("Failed to read Library source entry: {err}"))?;
        let source_path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("Failed to inspect Library source entry: {err}"))?;
        if source_path
            .file_name()
            .is_some_and(|name| name == LIBRARY_MOVE_LOCK_FILE)
            && file_type.is_file()
        {
            continue;
        }
        if is_reparse_point(&source_path)? {
            return Err(format!(
                "Library relocation does not follow symlinks or reparse points: {}",
                source_path.display()
            ));
        }

        let relative_path = source_path
            .strip_prefix(source_root)
            .map_err(|err| format!("Failed to build Library copy path: {err}"))?;
        let destination_path = destination.join(relative_path);
        if file_type.is_dir() {
            fs::create_dir_all(&destination_path)
                .map_err(|err| format!("Failed to create Library destination folder: {err}"))?;
            copy_library_tree(source_root, &source_path, destination, files)?;
            continue;
        }
        if !file_type.is_file() {
            return Err(format!(
                "Library relocation cannot copy '{}'.",
                source_path.display()
            ));
        }

        let bytes = fs::copy(&source_path, &destination_path)
            .map_err(|err| format!("Failed to copy '{}': {err}", source_path.display()))?;
        files.push(CopiedFile {
            relative_path: relative_path.to_path_buf(),
            bytes,
        });
    }
    Ok(())
}

fn verify_library_copy(destination: &Path, files: &[CopiedFile]) -> Result<(), String> {
    for copied in files {
        let path = destination.join(&copied.relative_path);
        let metadata = fs::metadata(&path).map_err(|err| {
            format!(
                "Library copy verification could not read '{}': {err}",
                path.display()
            )
        })?;
        if !metadata.is_file() || metadata.len() != copied.bytes {
            return Err(format!(
                "Library copy verification failed for '{}'.",
                path.display()
            ));
        }
    }
    Ok(())
}

fn staging_marker_path(staging: &Path, operation_id: &str) -> PathBuf {
    staging.join(format!("{STAGING_PREFIX}{operation_id}.json"))
}

fn write_staging_marker(staging: &Path, operation_id: &str) -> Result<(), String> {
    fs::write(staging_marker_path(staging, operation_id), operation_id)
        .map_err(|err| format!("Failed to mark staged Library copy: {err}"))
}

fn clear_owned_tree(path: &Path, operation_id: &str) -> Result<(), String> {
    let marker = staging_marker_path(path, operation_id);
    let recorded = fs::read_to_string(&marker)
        .map_err(|err| format!("Failed to verify staged Library copy: {err}"))?;
    if recorded != operation_id {
        return Err(
            "Refusing to remove a destination that does not belong to this Library relocation."
                .into(),
        );
    }
    fs::remove_dir_all(path)
        .map_err(|err| format!("Failed to remove incomplete Library copy: {err}"))
}

fn publish_staging(staging: &Path, destination: &Path) -> Result<(), String> {
    fs::remove_dir(destination)
        .map_err(|err| format!("Library destination changed during relocation: {err}"))?;
    if let Err(err) = fs::rename(staging, destination) {
        let _ = fs::create_dir(destination);
        return Err(format!("Failed to publish relocated Library: {err}"));
    }
    Ok(())
}

fn remap_path(path: &str, source: &Path, destination: &Path) -> Option<String> {
    let candidate = Path::new(path);
    if !path_is_within(candidate, source) {
        return None;
    }
    let source_norm = PathBuf::from(config::display_path(source));
    let candidate_norm = PathBuf::from(config::display_path(candidate));
    let mut candidate_components = candidate_norm.components();
    for source_component in source_norm.components() {
        let candidate_component = candidate_components.next()?;
        let src_s = source_component.as_os_str().to_string_lossy();
        let cand_s = candidate_component.as_os_str().to_string_lossy();
        #[cfg(windows)]
        let matched = src_s.eq_ignore_ascii_case(&cand_s);
        #[cfg(not(windows))]
        let matched = src_s == cand_s;
        if !matched {
            return None;
        }
    }
    let mut remapped = PathBuf::from(config::display_path(destination));
    for component in candidate_components {
        remapped.push(component.as_os_str());
    }
    Some(config::display_path(&remapped))
}

fn remap_library_paths(config: &mut AppConfig, source: &Path, destination: &Path) {
    config::map_config_paths(config, |path| remap_path(path, source, destination));
}

fn carry_live_library_state(config: &mut AppConfig, current: &AppConfig) {
    let (Some(target), Some(source)) = (
        config.frontend_data.as_object_mut(),
        current.frontend_data.as_object(),
    ) else {
        return;
    };

    // Options owns preferences, but these values can change in another window
    // while the Options dialog is open. Start from the persisted state so a
    // relocation preserves the current session's resume point, Favorites, and
    // per-folder sort choices before their paths are rewritten below.
    let drop_last_opened = target.get("continue_last") == Some(&serde_json::Value::Bool(false));
    for key in [
        "last_opened_path",
        "last_active_image",
        "favorites",
        "favorites_collapsed",
        "directory_sort",
    ] {
        if key == "last_opened_path" && drop_last_opened {
            target.remove(key);
            continue;
        }
        match source.get(key) {
            Some(value) => {
                target.insert(key.to_string(), value.clone());
            }
            None => {
                target.remove(key);
            }
        }
    }
}

fn retain_retired_library_path(
    config: &mut AppConfig,
    current: &AppConfig,
    source: &Path,
    destination: &Path,
) {
    let mut retired = current
        .frontend_data
        .get(RETIRED_LIBRARY_PATHS_KEY)
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && !same_path(path, destination))
        .map(|path| config::display_path(&path))
        .collect::<Vec<_>>();
    let source = config::display_path(source);
    if !retired
        .iter()
        .any(|path| path.eq_ignore_ascii_case(&source))
    {
        retired.push(source);
    }
    if retired.len() > RETIRED_LIBRARY_PATH_LIMIT {
        retired.drain(..retired.len() - RETIRED_LIBRARY_PATH_LIMIT);
    }
    config.frontend_data[RETIRED_LIBRARY_PATHS_KEY] = serde_json::json!(retired);
}

fn remove_old_library_with_backoff(source: &Path) -> std::io::Result<()> {
    let mut last_err = match fs::remove_dir_all(source) {
        Ok(()) => return Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => err,
    };
    for &delay_ms in REMOVE_SOURCE_BACKOFF_MS {
        std::thread::sleep(Duration::from_millis(delay_ms));
        match fs::remove_dir_all(source) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

pub(crate) fn move_library(
    app_handle: AppHandle,
    mut config: AppConfig,
    destination: String,
) -> Result<LibraryMoveResult, String> {
    let roaming_path = crate::commands::config::roaming_dir_path(&app_handle);
    let current = config::load_config(&roaming_path);
    if current.portable_mode != config.portable_mode {
        return Err("Apply the config storage mode change before moving the Library.".into());
    }

    let configured_source = config::configured_library_dir()?;
    fs::create_dir_all(&configured_source)
        .map_err(|e| format!("Failed to create library directory: {e}"))?;
    if is_reparse_point(&configured_source)? {
        return Err("The current Library location is not safe to relocate.".into());
    }
    let source = fs::canonicalize(&configured_source)
        .map_err(|err| format!("Failed to resolve current Library: {err}"))?;
    if is_filesystem_root(&source) || is_reparse_point(&source)? {
        return Err("The current Library location is not safe to relocate.".into());
    }

    let use_default_destination = destination.trim().is_empty();
    let selected_destination = if use_default_destination {
        let default = config::default_library_dir()?;
        fs::create_dir_all(&default)
            .map_err(|err| format!("Failed to create the default Library folder: {err}"))?;
        default
    } else {
        PathBuf::from(destination.trim())
    };
    if !selected_destination.is_absolute() {
        return Err("Library location must be an absolute path".into());
    }
    if !selected_destination.is_dir() {
        return Err("Choose an existing empty folder for the Library".into());
    }
    if selected_destination.is_dir() && is_reparse_point(&selected_destination)? {
        return Err("The Library location cannot be a symlink or reparse point".into());
    }
    let destination = fs::canonicalize(&selected_destination)
        .map_err(|err| format!("Failed to resolve Library destination: {err}"))?;
    ensure_empty_writable_destination(&source, &destination)?;
    crate::commands::watchers::validate_library_watch_path(&destination)?;

    let mut lock = LibraryMoveLock::acquire(&source, &destination)?;
    app_handle
        .state::<crate::network::DownloadCancelFlag>()
        .cancel_all();

    let operation_id = format!(
        "{}-{}",
        std::process::id(),
        MOVE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let staging = destination
        .parent()
        .ok_or("Library destination has no parent folder")?
        .join(format!("{STAGING_PREFIX}{operation_id}"));
    fs::create_dir(&staging)
        .map_err(|err| format!("Failed to create Library staging folder: {err}"))?;
    if let Err(err) = write_staging_marker(&staging, &operation_id) {
        let _ = fs::remove_dir(&staging);
        return Err(err);
    }

    let mut copied_files = Vec::new();
    if let Err(err) = copy_library_tree(&source, &source, &staging, &mut copied_files)
        .and_then(|_| verify_library_copy(&staging, &copied_files))
    {
        let _ = clear_owned_tree(&staging, &operation_id);
        return Err(err);
    }

    if let Err(err) = publish_staging(&staging, &destination) {
        let _ = clear_owned_tree(&staging, &operation_id);
        return Err(err);
    }

    carry_live_library_state(&mut config, &current);
    if use_default_destination {
        if let Some(data) = config.frontend_data.as_object_mut() {
            data.remove(LIBRARY_PATH_KEY);
        }
    } else {
        config.frontend_data[LIBRARY_PATH_KEY] =
            serde_json::json!(config::display_path(&destination));
    }
    remap_library_paths(&mut config, &source, &destination);
    retain_retired_library_path(&mut config, &current, &source, &destination);
    if let Err(err) = config::save_config_unchecked(&roaming_path, config) {
        let _ = clear_owned_tree(&destination, &operation_id);
        let _ = fs::create_dir(&destination);
        return Err(format!(
            "Library data was copied, but settings were not updated: {err}"
        ));
    }

    let watcher_warning =
        crate::commands::watchers::rebind_library_watcher(app_handle.clone()).err();
    let _ = app_handle.emit(
        "library-relocated",
        serde_json::json!({
            "oldPath": config::display_path(&source),
            "libraryPath": config::display_path(&destination),
        }),
    );

    let cleanup_warning = remove_old_library_with_backoff(&source)
        .err()
        .map(|err| format!("Library moved, but the old folder could not be removed: {err}"));
    if cleanup_warning.is_some() {
        lock.retain_library_lock();
    }
    let _ = fs::remove_file(staging_marker_path(&destination, &operation_id));

    Ok(LibraryMoveResult {
        old_path: config::display_path(&source),
        library_path: config::display_path(&destination),
        cleanup_warning,
        watcher_warning,
    })
}

#[cfg(test)]
#[path = "tests/library_tests.rs"]
mod library_tests;
