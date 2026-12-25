use super::*;
use std::path::PathBuf;
use std::time::Instant;

fn repo_test_file(rel: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test-files")
        .join(rel)
}

fn encode_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let image = RgbaImage::from_pixel(width, height, image::Rgba(color));
    let mut out = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode png");
    out
}

fn encode_bmp(width: u32, height: u32) -> Vec<u8> {
    let image = RgbaImage::from_pixel(width, height, image::Rgba([255, 0, 0, 255]));
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Bmp)
        .expect("encode bmp");
    out
}

fn make_webp_with_anmf(
    subchunk_id: &[u8; 4],
    subchunk_data: &[u8],
    shared_pad: Option<u8>,
) -> Vec<u8> {
    let mut anmf_payload = vec![0u8; 16];
    anmf_payload.extend_from_slice(subchunk_id);
    anmf_payload.extend_from_slice(&(subchunk_data.len() as u32).to_le_bytes());
    anmf_payload.extend_from_slice(subchunk_data);

    let anmf_size = anmf_payload.len() as u32;
    let mut body = Vec::new();
    body.extend_from_slice(b"WEBP");
    body.extend_from_slice(b"ANMF");
    body.extend_from_slice(&anmf_size.to_le_bytes());
    body.extend_from_slice(&anmf_payload);
    if let Some(pad) = shared_pad {
        body.push(pad);
    }

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[test]
fn check_dimensions_enforces_bounds() {
    assert!(check_dimensions(1, 1).is_ok());
    assert!(check_dimensions(MAX_IMAGE_DIMENSION, 1).is_ok());
    assert!(check_dimensions(1, MAX_IMAGE_DIMENSION).is_ok());
    assert!(check_dimensions(8192, 8192).is_ok());

    assert!(check_dimensions(0, 1).is_err());
    assert!(check_dimensions(1, 0).is_err());
    assert!(check_dimensions(MAX_IMAGE_DIMENSION + 1, 1).is_err());
    assert!(check_dimensions(1, MAX_IMAGE_DIMENSION + 1).is_err());
    assert!(check_dimensions(8192, 8193).is_err());
}

#[test]
fn rgba_from_pixels_preallocates_exact_capacity() {
    let image = rgba_from_pixels(37, 19, std::iter::repeat([10, 20, 30, 255]).take(37 * 19))
        .expect("rgba from pixels");
    assert_eq!((image.width(), image.height()), (37, 19));
    let raw = image.into_raw();
    assert_eq!(raw.len(), 37 * 19 * 4);
    assert_eq!(raw.capacity(), 37 * 19 * 4);
}

#[test]
fn webp_frame_input_normalizes_shared_anmf_odd_padding() {
    let odd_shared = make_webp_with_anmf(b"VP8 ", b"abc", Some(0));
    let normalized = webp_frame_input(&odd_shared);
    assert!(matches!(normalized, Cow::Owned(_)));
    let orig_size = u32::from_le_bytes(odd_shared[16..20].try_into().unwrap());
    let new_size = u32::from_le_bytes(normalized[16..20].try_into().unwrap());
    assert_eq!(new_size, orig_size + 1);

    let even_subchunk = make_webp_with_anmf(b"VP8 ", b"abcd", None);
    assert!(matches!(webp_frame_input(&even_subchunk), Cow::Borrowed(_)));

    let odd_missing_pad = make_webp_with_anmf(b"VP8 ", b"abc", None);
    assert!(matches!(
        webp_frame_input(&odd_missing_pad),
        Cow::Borrowed(_)
    ));

    let odd_nonzero_pad = make_webp_with_anmf(b"VP8 ", b"abc", Some(1));
    assert!(matches!(
        webp_frame_input(&odd_nonzero_pad),
        Cow::Borrowed(_)
    ));

    let truncated = &odd_shared[..14];
    assert!(matches!(webp_frame_input(truncated), Cow::Borrowed(_)));
    assert!(matches!(webp_frame_input(b"not-a-webp"), Cow::Borrowed(_)));
}

#[test]
fn render_svg_scales_and_returns_premultiplied_rgba() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="rgb(255,0,0)" fill-opacity="0.5"/></svg>"#;
    let rendered = render_svg(svg, 64).expect("render svg");
    let DecodedThumbnail::Premultiplied {
        width,
        height,
        rgba,
    } = rendered
    else {
        panic!("expected premultiplied SVG output");
    };
    assert_eq!((width, height), (64, 32));
    assert_eq!(rgba.len(), (width * height * 4) as usize);

    let offset = ((16 * width + 32) * 4) as usize;
    let pixel = &rgba[offset..offset + 4];
    assert!(pixel[3] >= 120 && pixel[3] <= 136, "alpha={}", pixel[3]);
    assert!(
        pixel[0] >= 120 && pixel[0] <= 136,
        "expected premultiplied red channel, got {pixel:?}"
    );
    assert!(pixel[1] <= 10 && pixel[2] <= 10, "pixel={pixel:?}");

    let first_db = EMPTY_SVG_FONTS.get().expect("empty fontdb cached").clone();
    let _ = render_svg(svg, 32).expect("second svg render");
    let second_db = EMPTY_SVG_FONTS.get().expect("empty fontdb still cached");
    assert!(Arc::ptr_eq(&first_db, second_db));
}

#[test]
fn render_svg_enforces_limits_and_handles_invalid_inputs() {
    let oversized = vec![b' '; MAX_SVG_BYTES + 1];
    let err = render_svg(&oversized, 64).unwrap_err();
    assert_eq!(err, "SVG input exceeds the thumbnail limit.");

    assert!(render_svg(b"<svg><broken", 64).is_err());

    let external_href = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><image href="https://example.invalid/x.png" width="16" height="16"/><rect width="16" height="16" fill="blue"/></svg>"#;
    let DecodedThumbnail::Premultiplied {
        width,
        height,
        rgba,
    } = render_svg(external_href, 32).expect("external href should be ignored")
    else {
        panic!("expected premultiplied SVG output");
    };
    assert_eq!((width, height), (32, 32));
    let offset = ((8 * width + 8) * 4) as usize;
    assert_eq!(rgba[offset + 2], 255);

    let fixture = std::fs::read(repo_test_file("gfl-spinner.svg")).expect("read svg fixture");
    let rendered = render_svg(&fixture, 128).expect("render svg fixture");
    assert_eq!(rendered.width().max(rendered.height()), 128);
}

#[test]
fn decode_first_frame_rejects_invalid_and_oversized_inputs() {
    assert_eq!(
        decode_first_frame(b"x", 0).unwrap_err(),
        "Thumbnail size is outside the supported range."
    );
    assert_eq!(
        decode_first_frame(&[], 64).unwrap_err(),
        "Image input exceeds the thumbnail limit."
    );

    let non_image_binary = vec![0xA5u8; MAX_SVG_BYTES + 1];
    let started = Instant::now();
    assert!(decode_first_frame(&non_image_binary, 64).is_err());
    assert!(
        started.elapsed().as_millis() < 500,
        "oversized binary input should fail fast"
    );

    let non_image_ascii = vec![b'A'; MAX_SVG_BYTES + 1];
    let started = Instant::now();
    assert!(decode_first_frame(&non_image_ascii, 64).is_err());
    assert!(
        started.elapsed().as_millis() < 500,
        "oversized ASCII non-image should skip full UTF-8 scan"
    );

    let mut oversized_svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec();
    oversized_svg.resize(MAX_SVG_BYTES + 1, b' ');
    assert_eq!(
        decode_first_frame(&oversized_svg, 64).unwrap_err(),
        "SVG input exceeds the thumbnail limit."
    );

    let bmp = encode_bmp(8, 8);
    assert_eq!(
        decode_first_frame(&bmp, 64).unwrap_err(),
        "This format does not have a native thumbnail decoder."
    );
}

#[test]
fn decode_first_frame_decodes_png_apng_webp_avif_and_svg() {
    let small_png = encode_png(32, 16, [10, 200, 30, 255]);
    let DecodedThumbnail::Straight(decoded) = decode_first_frame(&small_png, 64).expect("small png")
    else {
        panic!("expected straight RGBA for PNG");
    };
    assert_eq!((decoded.width(), decoded.height()), (32, 16));
    assert_eq!(decoded.get_pixel(0, 0).0, [10, 200, 30, 255]);

    let large_png = encode_png(200, 100, [20, 40, 240, 255]);
    let scaled = decode_first_frame(&large_png, 50).expect("scaled png");
    assert_eq!(scaled.width(), 50);
    assert_eq!(scaled.height(), 25);

    let wide_png = encode_png(1200, 600, [255, 255, 255, 255]);
    let capped = decode_first_frame(&wide_png, 4096).expect("capped png");
    assert_eq!(capped.width(), MAX_THUMBNAIL_DIMENSION);

    for (rel, expect_premultiplied) in [
        ("apng/export_1785518835803.apng", false),
        ("apng/still_single_frame.apng", false),
        ("webp/still_single_frame.webp", false),
        ("webp/Mine_(Idol)_S2_09.webp", false),
        ("avif/still_single_frame.avif", false),
        ("avif/export_1788174887667.avif", false),
        ("gfl-spinner.svg", true),
    ] {
        let bytes = std::fs::read(repo_test_file(rel)).expect("read fixture");
        let thumb = decode_first_frame(&bytes, 128).unwrap_or_else(|e| panic!("{rel}: {e}"));
        assert!(thumb.width() > 0 && thumb.width() <= 128, "{rel}");
        assert!(thumb.height() > 0 && thumb.height() <= 128, "{rel}");
        assert_eq!(
            matches!(thumb, DecodedThumbnail::Premultiplied { .. }),
            expect_premultiplied,
            "{rel}"
        );
    }
}
