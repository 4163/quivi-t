use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const MAX_CAPTURE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_BITMAP_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;
const HASH_BUFFER_BYTES: usize = 64 * 1024;
const SNIFF_HEADER_BYTES: usize = 1024;
const DIB_HEADER_BYTES: usize = 124;
const BMP_HEADER_BYTES: usize = 14;

// An explicit BMP pixel offset avoids headerless decoding skips in V4/V5 bitfield DIBs.
struct BmpReader {
    file: File,
    header: [u8; BMP_HEADER_BYTES],
    position: u64,
}

impl Read for BmpReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position < self.header.len() as u64 {
            let offset = self.position as usize;
            let n = buffer.len().min(self.header.len() - offset);
            buffer[..n].copy_from_slice(&self.header[offset..offset + n]);
            self.position += n as u64;
            return Ok(n);
        }
        let n = self.file.read(buffer)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for BmpReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let position = match from {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => {
                (self.file.metadata()?.len() + self.header.len() as u64).checked_add_signed(offset)
            }
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid bitmap seek"))?;
        self.file.seek(SeekFrom::Start(
            position.saturating_sub(self.header.len() as u64),
        ))?;
        self.position = position;
        Ok(position)
    }
}

pub struct PreparedImage {
    pub path: PathBuf,
    pub filename: String,
    pub hash: String,
}

enum CaptureHead {
    Raster(image::ImageFormat),
    SvgLike,
    Unknown,
}

fn sniff_capture_head(file: &mut File) -> io::Result<CaptureHead> {
    let mut head = [0u8; SNIFF_HEADER_BYTES];
    let n = file.read(&mut head)?;
    if let Ok(format) = image::guess_format(&head[..n]) {
        return Ok(CaptureHead::Raster(format));
    }
    let starts_with_lt = String::from_utf8_lossy(&head[..n])
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<');
    Ok(if starts_with_lt {
        CaptureHead::SvgLike
    } else {
        CaptureHead::Unknown
    })
}

fn validate_utf8(file: &mut File) -> Result<(), String> {
    let mut buffer = [0u8; HASH_BUFFER_BYTES];
    let mut carry = 0usize;
    loop {
        let n = file
            .read(&mut buffer[carry..])
            .map_err(|_| "Dropped SVG is not valid UTF-8")?;
        if n == 0 {
            return if carry == 0 {
                Ok(())
            } else {
                Err("Dropped SVG is not valid UTF-8".into())
            };
        }
        let len = carry + n;
        match std::str::from_utf8(&buffer[..len]) {
            Ok(_) => carry = 0,
            Err(error) if error.error_len().is_none() => {
                let valid_up_to = error.valid_up_to();
                carry = len - valid_up_to;
                buffer.copy_within(valid_up_to..len, 0);
            }
            Err(_) => return Err("Dropped SVG is not valid UTF-8".into()),
        }
    }
}

pub fn has_image_header(path: &Path) -> Result<bool, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    Ok(!matches!(
        sniff_capture_head(&mut file).map_err(|error| error.to_string())?,
        CaptureHead::Unknown
    ))
}

pub fn svg_text(path: &Path) -> Result<Option<String>, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    match sniff_capture_head(&mut file).map_err(|e| e.to_string())? {
        CaptureHead::Raster(_) => return Ok(None),
        CaptureHead::Unknown => return Err("Dropped content is not a supported image".into()),
        CaptureHead::SvgLike => {}
    }
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > MAX_SVG_BYTES as u64 {
        return Err("Dropped SVG exceeds the 8 MiB limit".into());
    }
    file.rewind().map_err(|e| e.to_string())?;
    let mut text = String::with_capacity(size as usize);
    file.read_to_string(&mut text)
        .map_err(|_| "Dropped SVG is not valid UTF-8")?;
    Ok(Some(text))
}

pub fn prepare(
    path: &Path,
    dib: bool,
    sanitized_svg: Option<&str>,
) -> Result<PreparedImage, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let limit = if dib {
        MAX_BITMAP_BYTES
    } else {
        MAX_CAPTURE_BYTES
    };
    if size == 0 || size > limit as u64 {
        return Err("Dropped image is empty or exceeds the size limit".into());
    }
    let (prepared_path, extension, hash) = if dib {
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        use image::ImageDecoder;
        let mut header = [0; DIB_HEADER_BYTES];
        let header_len = (size as usize).min(header.len());
        file.read_exact(&mut header[..header_len])
            .map_err(|e| e.to_string())?;
        let header = bmp_header_from_dib(&header[..header_len], size as usize)?;
        file.rewind().map_err(|e| e.to_string())?;
        let decoder = image::codecs::bmp::BmpDecoder::new(BufReader::new(BmpReader {
            file,
            header,
            position: 0,
        }))
        .map_err(|e| format!("Invalid dropped bitmap: {e}"))?;
        if decoder.total_bytes() > MAX_BITMAP_BYTES as u64 {
            return Err("Dropped bitmap exceeds the pixel limit".into());
        }
        let decoded = image::DynamicImage::from_decoder(decoder)
            .map_err(|e| format!("Invalid dropped bitmap: {e}"))?;
        let out_path = path.with_extension("png");
        let output = File::create(&out_path).map_err(|e| e.to_string())?;
        let mut writer = BufWriter::new(output);
        let encoder = PngEncoder::new_with_quality(
            &mut writer,
            CompressionType::Fast,
            FilterType::Sub,
        );
        decoded
            .write_with_encoder(encoder)
            .map_err(|e| e.to_string())?;
        let output = writer
            .into_inner()
            .map_err(|e| e.into_error().to_string())?;
        if output.metadata().map_err(|e| e.to_string())?.len() > MAX_CAPTURE_BYTES as u64 {
            return Err("Dropped image exceeds the 128 MiB limit".into());
        }
        drop(output);
        let hash = file_hash(&out_path)?;
        (out_path, "png", hash)
    } else {
        match sniff_capture_head(&mut file).map_err(|e| e.to_string())? {
            CaptureHead::Unknown => {
                return Err("Dropped content is not a supported image".into());
            }
            CaptureHead::SvgLike => {
                if size > MAX_SVG_BYTES as u64 {
                    return Err("Dropped SVG exceeds the 8 MiB limit".into());
                }
                file.rewind().map_err(|e| e.to_string())?;
                validate_utf8(&mut file)?;
                drop(file);
                let clean = sanitized_svg.ok_or("Dropped SVG must be sanitized before saving")?;
                if clean.len() > MAX_SVG_BYTES || !clean.trim_start().starts_with("<svg") {
                    return Err("Dropped SVG was rejected".into());
                }
                let out_path = path.with_extension("svg");
                fs::write(&out_path, clean).map_err(|e| e.to_string())?;
                let hash = hash_bytes(clean.as_bytes());
                (out_path, "svg", hash)
            }
            CaptureHead::Raster(format) => {
                let extension = match format {
                    image::ImageFormat::Png => "png",
                    image::ImageFormat::Jpeg => "jpg",
                    image::ImageFormat::Gif => "gif",
                    image::ImageFormat::WebP => "webp",
                    image::ImageFormat::Bmp => "bmp",
                    image::ImageFormat::Ico => "ico",
                    image::ImageFormat::Avif => "avif",
                    image::ImageFormat::Tiff => "tiff",
                    _ => return Err("Dropped image format is not supported".into()),
                };
                let (width, height) = if format == image::ImageFormat::Avif {
                    avif_dimensions_from_file(&mut file)?
                } else {
                    file.rewind().map_err(|e| e.to_string())?;
                    image::ImageReader::with_format(BufReader::new(&mut file), format)
                        .into_dimensions()
                        .map_err(|e| format!("Invalid dropped image: {e}"))?
                };
                check_dimensions(width, height)?;
                file.rewind().map_err(|e| e.to_string())?;
                let hash = hash_reader(&mut file)?;
                (path.to_path_buf(), extension, hash)
            }
        }
    };
    Ok(PreparedImage {
        path: prepared_path,
        filename: format!("drop-{hash}.{extension}"),
        hash,
    })
}

pub fn file_hash(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    hash_reader(&mut file)
}

fn hash_reader(reader: &mut impl Read) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut buffer = [0; HASH_BUFFER_BYTES];
    loop {
        let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn check_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > MAX_BITMAP_BYTES as u64 / 4
    {
        return Err("Dropped image dimensions exceed the pixel limit".into());
    }
    Ok(())
}

#[cfg(windows)]
fn avif_dimensions_from_file(file: &mut File) -> Result<(u32, u32), String> {
    file.rewind().map_err(|e| e.to_string())?;
    if let Some(dimensions) = crate::formats::read_mp4_dimensions(file) {
        return Ok(dimensions);
    }
    file.rewind().map_err(|e| e.to_string())?;
    let capacity = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let parsed =
        aom_decode::avif::Avif::parse_avif(&bytes).map_err(|e| format!("Invalid AVIF: {e}"))?;
    let metadata = parsed
        .primary_item_metadata()
        .map_err(|e| format!("Invalid AVIF: {e}"))?;
    Ok((
        metadata.max_frame_width.get(),
        metadata.max_frame_height.get(),
    ))
}

#[cfg(not(windows))]
fn avif_dimensions_from_file(file: &mut File) -> Result<(u32, u32), String> {
    file.rewind().map_err(|e| e.to_string())?;
    image::ImageReader::with_format(BufReader::new(file), image::ImageFormat::Avif)
        .into_dimensions()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
fn avif_dimensions(path: &Path) -> Result<(u32, u32), String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    avif_dimensions_from_file(&mut file)
}

fn bmp_header_from_dib(bytes: &[u8], size: usize) -> Result<[u8; BMP_HEADER_BYTES], String> {
    if bytes.len() < 40 {
        return Err("Dropped bitmap header is incomplete".into());
    }
    let u32_at = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let header = u32_at(0) as usize;
    if ![40, 52, 56, 108, 124].contains(&header) || header > bytes.len() {
        return Err("Dropped bitmap header is not supported".into());
    }
    let width = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let height = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
    if width <= 0 || height == i32::MIN {
        return Err("Invalid dropped bitmap dimensions".into());
    }
    check_dimensions(width as u32, height.unsigned_abs())?;
    let depth = u16::from_le_bytes(bytes[14..16].try_into().unwrap());
    let compression = u32_at(16);
    if ![1, 4, 8, 16, 24, 32].contains(&depth) || ![0, 3, 6].contains(&compression) {
        return Err("Dropped bitmap encoding is not supported".into());
    }
    let palette = if u32_at(32) != 0 {
        u32_at(32) as usize
    } else if depth <= 8 {
        1 << depth
    } else {
        0
    };
    let masks = if header == 40 {
        match compression {
            3 => 12,
            6 => 16,
            _ => 0,
        }
    } else {
        0
    };
    let offset = header
        .checked_add(masks)
        .and_then(|n| palette.checked_mul(4).and_then(|p| n.checked_add(p)))
        .filter(|n| *n <= size)
        .ok_or("Invalid dropped bitmap layout")?;
    let mut header = [0; BMP_HEADER_BYTES];
    header[..2].copy_from_slice(b"BM");
    header[2..6].copy_from_slice(&((size + BMP_HEADER_BYTES) as u32).to_le_bytes());
    header[10..14].copy_from_slice(&((offset + BMP_HEADER_BYTES) as u32).to_le_bytes());
    Ok(header)
}

#[cfg(test)]
#[path = "tests/image_import_tests.rs"]
mod image_import_tests;
