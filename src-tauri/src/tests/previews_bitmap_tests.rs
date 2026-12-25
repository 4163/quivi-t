use super::*;
use windows::Win32::Graphics::Gdi::{GetObjectW, BITMAP};

fn read_dib_bgra(bitmap: &Bitmap) -> Vec<u8> {
    let mut info = BITMAP::default();
    let written = unsafe {
        GetObjectW(
            bitmap.handle.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut info as *mut BITMAP).cast()),
        )
    };
    assert!(written > 0, "GetObjectW failed");
    assert!(!info.bmBits.is_null(), "DIB bmBits should not be null");
    let byte_len = (info.bmWidth as usize) * (info.bmHeight as usize) * 4;
    unsafe { std::slice::from_raw_parts(info.bmBits.cast::<u8>(), byte_len).to_vec() }
}

#[test]
fn validate_dimensions_enforces_positive_i32_and_byte_length() {
    assert_eq!(validate_dimensions(1, 1, 4).unwrap(), (1, 1));
    assert_eq!(validate_dimensions(64, 32, 64 * 32 * 4).unwrap(), (64, 32));

    for (w, h, len) in [
        (0, 1, 0),
        (1, 0, 0),
        (0, 0, 0),
        ((i32::MAX as u32) + 1, 1, 4),
        (1, (i32::MAX as u32) + 1, 4),
        (u32::MAX, u32::MAX, 4),
        (2, 2, 12),
        (2, 2, 20),
    ] {
        let err = validate_dimensions(w, h, len).unwrap_err();
        assert_eq!(err.code(), E_INVALIDARG, "dims=({w}, {h}, {len})");
    }
}

#[test]
fn bitmap_new_rejects_empty_and_premultiplies_straight_rgba() {
    let empty = image::RgbaImage::new(0, 0);
    let err = Bitmap::new(&empty).err().expect("empty image must fail");
    assert_eq!(err.code(), E_INVALIDARG);

    let img = image::RgbaImage::from_pixel(2, 1, image::Rgba([200, 100, 50, 128]));
    let bmp = Bitmap::new(&img).expect("create DIB from straight RGBA");
    let bgra = read_dib_bgra(&bmp);
    // (c * 128 + 127) / 255
    let expected = [
        ((50u16 * 128 + 127) / 255) as u8,
        ((100u16 * 128 + 127) / 255) as u8,
        ((200u16 * 128 + 127) / 255) as u8,
        128,
    ];
    assert_eq!(&bgra[..4], &expected);
    assert_eq!(&bgra[4..8], &expected);
}

#[test]
fn bitmap_from_premultiplied_rgba_swaps_rb_without_remultiplying() {
    let err = Bitmap::from_premultiplied_rgba(0, 4, &[])
        .err()
        .expect("zero width must fail");
    assert_eq!(err.code(), E_INVALIDARG);

    let err = Bitmap::from_premultiplied_rgba(2, 2, &[0u8; 8])
        .err()
        .expect("short buffer must fail");
    assert_eq!(err.code(), E_INVALIDARG);

    // Already-premultiplied RGBA pixel: R=128, G=64, B=32, A=128.
    let pixels = [128u8, 64, 32, 128, 10, 20, 30, 255];
    let bmp = Bitmap::from_premultiplied_rgba(2, 1, &pixels).expect("create premultiplied DIB");
    let bgra = read_dib_bgra(&bmp);
    assert_eq!(bgra, vec![32, 64, 128, 128, 30, 20, 10, 255]);
}

#[test]
fn svg_premultiplied_thumbnail_converts_directly_to_dib() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="rgb(255,0,0)" fill-opacity="0.5"/></svg>"#;
    let decoded = super::super::super::thumb_decoders::decode_first_frame(svg, 16)
        .expect("decode svg");
    let super::super::super::thumb_decoders::DecodedThumbnail::Premultiplied {
        width,
        height,
        rgba,
    } = decoded
    else {
        panic!("expected premultiplied SVG thumbnail");
    };
    let bmp = Bitmap::from_premultiplied_rgba(width, height, &rgba).expect("svg dib");
    let bgra = read_dib_bgra(&bmp);
    let center = ((8 * width + 8) * 4) as usize;
    assert_eq!(bgra[center], rgba[center + 2]);
    assert_eq!(bgra[center + 1], rgba[center + 1]);
    assert_eq!(bgra[center + 2], rgba[center]);
    assert_eq!(bgra[center + 3], rgba[center + 3]);
    assert!(bgra[center + 2] >= 120 && bgra[center + 2] <= 136);
    assert!(bgra[center + 3] >= 120 && bgra[center + 3] <= 136);
}
