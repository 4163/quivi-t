use super::{
    parse_local_path,
    registry::{Capture, Payload},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};
use windows::Win32::Foundation::{HGLOBAL, S_OK};
use windows::Win32::System::Com::{
    CoCreateGuid, CoInitializeEx, CoUninitialize, IDataObject, COINIT_MULTITHREADED,
    DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    ReleaseStgMedium, CF_DIB, CF_DIBV5, CF_HDROP, CF_TEXT, CF_UNICODETEXT,
};
use windows::Win32::UI::Shell::{DragQueryFileW, FILEDESCRIPTORW, FILEGROUPDESCRIPTORW, HDROP};

pub(super) const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024;

pub(super) struct Formats {
    descriptor: u16,
    contents: u16,
    png: u16,
    mime_png: u16,
    url_w: u16,
    url_a: u16,
    uri_list: u16,
    text: u16,
    html: u16,
}

impl Formats {
    fn new() -> Self {
        let register = |name: &str| {
            let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(wide.as_ptr())) as u16 }
        };
        Self {
            descriptor: register("FileGroupDescriptorW"),
            contents: register("FileContents"),
            png: register("PNG"),
            mime_png: register("image/png"),
            url_w: register("UniformResourceLocatorW"),
            url_a: register("UniformResourceLocator"),
            uri_list: register("text/uri-list"),
            text: register("text/plain"),
            html: register("HTML Format"),
        }
    }

    pub(super) fn cached() -> &'static Self {
        static FORMATS: OnceLock<Formats> = OnceLock::new();
        FORMATS.get_or_init(Self::new)
    }

    pub(super) fn accepts(&self, object: &IDataObject) -> bool {
        [
            self.descriptor,
            self.png,
            self.mime_png,
            CF_DIBV5.0,
            CF_DIB.0,
            CF_HDROP.0,
            self.url_w,
            self.url_a,
            self.uri_list,
            self.text,
            CF_UNICODETEXT.0,
            CF_TEXT.0,
        ]
        .iter()
        .any(|id| offers_global(object, *id))
    }
}

pub(super) struct ComApartment;

impl ComApartment {
    pub(super) fn new() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| e.to_string())?;
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn format(id: u16, tymed: u32, index: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        tymed,
    }
}

fn offers_global(object: &IDataObject, id: u16) -> bool {
    // Shell data objects can report an unavailable format with S_FALSE.
    unsafe { object.QueryGetData(&format(id, TYMED_HGLOBAL.0 as u32, -1)) == S_OK }
}

pub(super) struct Medium(pub(super) STGMEDIUM);

impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) }
    }
}

fn get(object: &IDataObject, id: u16, tymed: u32, index: i32) -> Result<Medium, String> {
    unsafe { object.GetData(&format(id, tymed, index)) }
        .map(Medium)
        .map_err(|e| e.to_string())
}

pub(super) struct GlobalLockGuard {
    handle: HGLOBAL,
    ptr: *const u8,
    len: usize,
}

impl GlobalLockGuard {
    pub(super) fn lock(handle: HGLOBAL, limit: usize) -> Result<Self, String> {
        let size = unsafe { GlobalSize(handle) };
        if size == 0 || size > limit {
            return Err("Dropped data exceeds its size limit".into());
        }
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return Err("Unable to access dropped data".into());
        }
        Ok(Self {
            handle,
            ptr: ptr.cast::<u8>(),
            len: size,
        })
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}

pub(super) fn new_capture(dib: bool) -> Result<(Capture, File), String> {
    let guid = unsafe { CoCreateGuid() }.map_err(|e| e.to_string())?;
    let path =
        std::env::temp_dir().join(format!("quivit-drop-{}-{guid:?}.bin", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    Ok((Capture { path, dib }, file))
}

pub(super) fn parse_abandoned_capture_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("quivit-drop-")?;
    if !(rest.ends_with(".bin") || rest.ends_with(".png") || rest.ends_with(".svg")) {
        return None;
    }
    let (pid, _) = rest.split_once('-')?;
    pid.parse::<u32>().ok()
}

pub(super) fn cleanup_abandoned_captures_in(
    dir: &Path,
    current_pid: u32,
    is_running: impl Fn(u32) -> bool,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = parse_abandoned_capture_pid(&name.to_string_lossy()) else {
            continue;
        };
        if pid == current_pid || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if !is_running(pid) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub(super) fn cleanup_abandoned_captures() {
    cleanup_abandoned_captures_in(
        &std::env::temp_dir(),
        std::process::id(),
        crate::platform::process::is_running,
    );
}

fn dropped_path(object: &IDataObject) -> Option<String> {
    let medium = get(object, CF_HDROP.0, TYMED_HGLOBAL.0 as u32, -1).ok()?;
    let handle = HDROP(unsafe { medium.0.u.hGlobal }.0);
    let length = unsafe { DragQueryFileW(handle, 0, None) };
    if length == 0 || length >= 32768 {
        return None;
    }
    let mut path = vec![0; length as usize + 1];
    unsafe {
        DragQueryFileW(handle, 0, Some(&mut path));
    }
    Some(String::from_utf16_lossy(&path[..length as usize]))
}

fn check_cancel(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::SeqCst) {
        Err("Drop cancelled".into())
    } else {
        Ok(())
    }
}

pub(super) fn write_slice_cancelable(
    bytes: &[u8],
    writer: &mut impl Write,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
        check_cancel(cancelled)?;
        writer.write_all(chunk).map_err(|e| e.to_string())?;
    }
    check_cancel(cancelled)
}

pub(super) fn copy_with_limit_and_cancel(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: usize,
    cancelled: &AtomicBool,
) -> Result<usize, String> {
    let mut buffer = vec![0u8; STREAM_CHUNK_BYTES];
    let mut total = 0usize;
    loop {
        check_cancel(cancelled)?;
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n)
            .filter(|&count| count <= limit)
            .ok_or("Dropped image exceeds the size limit")?;
        writer.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
    }
    check_cancel(cancelled)?;
    Ok(total)
}

pub(super) fn stage_data_uri_with_limit(
    text: &str,
    limit: usize,
    cancelled: &AtomicBool,
) -> Result<Capture, String> {
    check_cancel(cancelled)?;
    let (header, encoded) = text.split_once(',').ok_or("Invalid inline image")?;
    if !header.ends_with(";base64") {
        return Err("Inline image encoding is not supported".into());
    }
    let unpadded = encoded.trim_end_matches('=');
    if unpadded.len().saturating_mul(3) / 4 > limit {
        return Err("Dropped image exceeds the size limit".into());
    }
    let bytes =
        crate::utils::base64_decode_bytes(encoded).ok_or("Invalid inline image encoding")?;
    if bytes.len() > limit {
        return Err("Dropped image exceeds the size limit".into());
    }
    let (capture, mut file) = new_capture(false)?;
    write_slice_cancelable(&bytes, &mut file, cancelled)?;
    Ok(capture)
}

pub(super) fn stage_medium(
    medium: Medium,
    dib: bool,
    cancelled: &AtomicBool,
) -> Result<Capture, String> {
    let (capture, mut file) = new_capture(dib)?;
    let limit = if dib {
        crate::image_import::MAX_BITMAP_BYTES
    } else {
        crate::image_import::MAX_CAPTURE_BYTES
    };
    if medium.0.tymed == TYMED_ISTREAM.0 as u32 {
        let stream = unsafe { medium.0.u.pstm.as_ref() }.ok_or("Dropped stream is missing")?;
        let _ = unsafe { stream.Seek(0, STREAM_SEEK_SET, None) };
        let mut buffer = vec![0; STREAM_CHUNK_BYTES];
        let mut total = 0usize;
        loop {
            check_cancel(cancelled)?;
            let mut count = 0;
            unsafe {
                stream.Read(
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    Some(&mut count),
                )
            }
            .ok()
            .map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            if count as usize > buffer.len() {
                return Err("Invalid dropped stream length".into());
            }
            total = total
                .checked_add(count as usize)
                .filter(|n| *n <= limit)
                .ok_or("Dropped image exceeds its size limit")?;
            file.write_all(&buffer[..count as usize])
                .map_err(|e| e.to_string())?;
        }
    } else if medium.0.tymed == TYMED_HGLOBAL.0 as u32 {
        let locked = GlobalLockGuard::lock(unsafe { medium.0.u.hGlobal }, limit)?;
        write_slice_cancelable(locked.as_slice(), &mut file, cancelled)?;
    } else {
        return Err("Dropped storage format is not supported".into());
    }
    check_cancel(cancelled)?;
    Ok(capture)
}

fn descriptor_name(object: &IDataObject, formats: &Formats) -> Option<String> {
    let medium = get(object, formats.descriptor, TYMED_HGLOBAL.0 as u32, -1).ok()?;
    let locked = GlobalLockGuard::lock(unsafe { medium.0.u.hGlobal }, MAX_DESCRIPTOR_BYTES).ok()?;
    let bytes = locked.as_slice();
    let offset = std::mem::offset_of!(FILEGROUPDESCRIPTORW, fgd);
    if bytes.len() < offset + std::mem::size_of::<FILEDESCRIPTORW>()
        || u32::from_le_bytes(bytes[..4].try_into().ok()?) == 0
    {
        return None;
    }
    let descriptor =
        unsafe { std::ptr::read_unaligned(bytes.as_ptr().add(offset).cast::<FILEDESCRIPTORW>()) };
    let filename = descriptor.cFileName;
    let length = filename
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(filename.len());
    Some(String::from_utf16_lossy(&filename[..length]))
}

fn text_value(object: &IDataObject, formats: &Formats) -> Option<String> {
    for (id, wide) in [
        (formats.url_w, true),
        (formats.url_a, false),
        (formats.uri_list, false),
        (CF_UNICODETEXT.0, true),
        (formats.text, false),
        (CF_TEXT.0, false),
    ] {
        let Ok(medium) = get(object, id, TYMED_HGLOBAL.0 as u32, -1) else {
            continue;
        };
        let Ok(locked) = GlobalLockGuard::lock(
            unsafe { medium.0.u.hGlobal },
            crate::image_import::MAX_SVG_BYTES,
        ) else {
            continue;
        };
        let bytes = locked.as_slice();
        let text = if wide {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .take_while(|n| *n != 0)
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or(&[])).into_owned()
        };
        for line in text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            if line.starts_with("data:image/")
                || parse_local_path(line).is_some()
                || tauri::Url::parse(line)
                    .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "file"))
            {
                return Some(line.into());
            }
        }
    }
    None
}

pub(super) fn receive(
    object: &IDataObject,
    formats: &Formats,
    cancelled: &AtomicBool,
) -> Result<Payload, String> {
    check_cancel(cancelled)?;
    let text = text_value(object, formats);
    let web_content = text.is_some() || offers_global(object, formats.html);
    let path = dropped_path(object);
    if let Some(path) = &path {
        let local = Path::new(path);
        if local
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("url"))
        {
            if let Some(target) = text {
                if let Some(local_target) = parse_local_path(&target) {
                    return Ok(Payload::Path(local_target));
                }
                return Ok(Payload::Url(target));
            }
            return Err("Dropped shortcut has no supported web URL".into());
        }
        if !web_content || local.is_dir() {
            return Ok(Payload::Path(path.clone()));
        }
        if local.is_file() && !crate::image_import::has_image_header(local).unwrap_or(true) {
            return Ok(Payload::Path(path.clone()));
        }
    }
    if let Some(ref t) = text {
        if let Some(local_path) = parse_local_path(t) {
            return Ok(Payload::Path(local_path));
        }
    }
    let mut image_offered = false;
    if let Some(name) = descriptor_name(object, formats) {
        let extension = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if crate::formats::is_image_ext(&extension) && extension != "mp4" {
            image_offered = true;
            if let Ok(medium) = get(object, formats.contents, TYMED_ISTREAM.0 as u32, 0)
                .or_else(|_| get(object, formats.contents, TYMED_HGLOBAL.0 as u32, 0))
            {
                return stage_medium(medium, false, cancelled).map(Payload::Capture);
            }
        }
    }
    for (id, dib) in [
        (formats.png, false),
        (formats.mime_png, false),
        (CF_DIBV5.0, true),
        (CF_DIB.0, true),
    ] {
        if let Ok(medium) = get(object, id, TYMED_HGLOBAL.0 as u32, -1) {
            return stage_medium(medium, dib, cancelled).map(Payload::Capture);
        }
    }
    if let Some(path) = path {
        if web_content && Path::new(&path).is_file() {
            let (capture, mut output) = new_capture(false)?;
            let mut input = File::open(&path).map_err(|e| e.to_string())?;
            copy_with_limit_and_cancel(
                &mut input,
                &mut output,
                crate::image_import::MAX_CAPTURE_BYTES,
                cancelled,
            )?;
            return Ok(Payload::Capture(capture));
        }
        return Ok(Payload::Path(path));
    }
    if let Some(text) = text {
        if text.starts_with("data:image/") {
            return stage_data_uri_with_limit(
                &text,
                crate::image_import::MAX_CAPTURE_BYTES,
                cancelled,
            )
            .map(Payload::Capture);
        }
        let offered_image = image_offered
            || [formats.png, formats.mime_png, CF_DIBV5.0, CF_DIB.0]
                .iter()
                .any(|&id| offers_global(object, id));
        if offered_image {
            return Err("The source could not provide the dropped image".into());
        }
        return Ok(Payload::Url(text));
    }
    Err("The browser did not provide image content or a supported URL".into())
}
