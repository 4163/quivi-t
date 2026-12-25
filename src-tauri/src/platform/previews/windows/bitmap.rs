use windows::{
    core::{Error, Result},
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, RECT},
        Graphics::Gdi::{
            AlphaBlend, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
            DeleteObject, SelectObject, AC_SRC_ALPHA, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
            SRCCOPY,
        },
    },
};

use crate::platform::gdi::{top_down_bgra_bitmap_info, ScopedHgdiobj, ScopedMemDc};

pub(super) unsafe fn paint_buffered(hdc: HDC, area: RECT, paint: impl FnOnce(HDC)) {
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    if hdc.0.is_null() || width <= 0 || height <= 0 {
        return;
    }
    let memory = ScopedMemDc(CreateCompatibleDC(Some(hdc)));
    if memory.0.is_invalid() {
        paint(hdc);
        return;
    }
    let bitmap = ScopedHgdiobj(CreateCompatibleBitmap(hdc, width, height).into());
    if bitmap.0.is_invalid() {
        paint(hdc);
        return;
    }
    let previous = SelectObject(memory.0, bitmap.0);
    paint(memory.0);
    let _ = BitBlt(
        hdc,
        area.left,
        area.top,
        width,
        height,
        Some(memory.0),
        0,
        0,
        SRCCOPY,
    );
    SelectObject(memory.0, previous);
}

fn validate_dimensions(width: u32, height: u32, byte_len: usize) -> Result<(i32, i32)> {
    if width == 0 || height == 0 {
        return Err(Error::from(E_INVALIDARG));
    }
    let width_i32 = i32::try_from(width).map_err(|_| Error::from(E_INVALIDARG))?;
    let height_i32 = i32::try_from(height).map_err(|_| Error::from(E_INVALIDARG))?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(4))
        .ok_or_else(|| Error::from(E_INVALIDARG))?;
    if expected != byte_len || expected > isize::MAX as usize {
        return Err(Error::from(E_INVALIDARG));
    }
    Ok((width_i32, height_i32))
}

fn create_dib(width: u32, height: u32, byte_len: usize) -> Result<(Bitmap, *mut u8)> {
    let (width_i32, height_i32) = validate_dimensions(width, height, byte_len)?;
    let info = top_down_bgra_bitmap_info(width, height);
    let mut bits = std::ptr::null_mut();
    let handle = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)? };
    let bitmap = Bitmap {
        handle,
        width: width_i32,
        height: height_i32,
    };
    if bits.is_null() {
        return Err(Error::from(E_FAIL));
    }
    Ok((bitmap, bits.cast::<u8>()))
}

pub(super) struct Bitmap {
    handle: HBITMAP,
    width: i32,
    height: i32,
}

impl Bitmap {
    pub fn new(image: &image::RgbaImage) -> Result<Self> {
        let raw = image.as_raw();
        let (bitmap, bits) = create_dib(image.width(), image.height(), raw.len())?;
        let output = unsafe { std::slice::from_raw_parts_mut(bits, raw.len()) };
        for (source, target) in raw.chunks_exact(4).zip(output.chunks_exact_mut(4)) {
            let alpha = source[3] as u16;
            target[0] = ((source[2] as u16 * alpha + 127) / 255) as u8;
            target[1] = ((source[1] as u16 * alpha + 127) / 255) as u8;
            target[2] = ((source[0] as u16 * alpha + 127) / 255) as u8;
            target[3] = source[3];
        }
        Ok(bitmap)
    }

    pub fn from_premultiplied_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self> {
        let (bitmap, bits) = create_dib(width, height, rgba.len())?;
        let output = unsafe { std::slice::from_raw_parts_mut(bits, rgba.len()) };
        for (source, target) in rgba.chunks_exact(4).zip(output.chunks_exact_mut(4)) {
            target[0] = source[2];
            target[1] = source[1];
            target[2] = source[0];
            target[3] = source[3];
        }
        Ok(bitmap)
    }

    pub fn into_raw(self) -> HBITMAP {
        let handle = self.handle;
        std::mem::forget(self);
        handle
    }

    pub fn paint(&self, hdc: HDC, area: RECT) {
        let width = (area.right - area.left).max(0);
        let height = (area.bottom - area.top).max(0);
        if width == 0 || height == 0 {
            return;
        }
        let scale = (width as f64 / self.width as f64)
            .min(height as f64 / self.height as f64)
            .min(1.0);
        let target_width = (self.width as f64 * scale).round().max(1.0) as i32;
        let target_height = (self.height as f64 * scale).round().max(1.0) as i32;
        unsafe {
            let memory = ScopedMemDc(CreateCompatibleDC(Some(hdc)));
            if memory.0.is_invalid() {
                return;
            }
            let previous = SelectObject(memory.0, self.handle.into());
            let _ = AlphaBlend(
                hdc,
                area.left + (width - target_width) / 2,
                area.top + (height - target_height) / 2,
                target_width,
                target_height,
                memory.0,
                0,
                0,
                self.width,
                self.height,
                BLENDFUNCTION {
                    BlendOp: 0,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            );
            SelectObject(memory.0, previous);
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.handle.into());
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/previews_bitmap_tests.rs"]
mod tests;
