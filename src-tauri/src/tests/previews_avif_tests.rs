use super::*;
use std::path::PathBuf;

fn repo_test_file(rel: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("test-files")
        .join(rel)
}

fn make_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn make_ftyp(major: &[u8; 4], minor_version: u32, compat: &[[u8; 4]]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + compat.len() * 4);
    body.extend_from_slice(major);
    body.extend_from_slice(&minor_version.to_be_bytes());
    for brand in compat {
        body.extend_from_slice(brand);
    }
    make_box(b"ftyp", &body)
}

fn make_tkhd(version: u8, track_id: u32) -> Vec<u8> {
    let mut body = vec![0u8; if version == 1 { 32 } else { 20 }];
    body[0] = version;
    let id_offset = if version == 1 { 20 } else { 12 };
    body[id_offset..id_offset + 4].copy_from_slice(&track_id.to_be_bytes());
    make_box(b"tkhd", &body)
}

fn make_stsc(entry_count: u32, first_chunk: u32, samples_per_chunk: u32, desc_idx: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&entry_count.to_be_bytes());
    body.extend_from_slice(&first_chunk.to_be_bytes());
    body.extend_from_slice(&samples_per_chunk.to_be_bytes());
    body.extend_from_slice(&desc_idx.to_be_bytes());
    make_box(b"stsc", &body)
}

fn make_av01_entry(config: &[u8], extra_props: &[u8]) -> Vec<u8> {
    let mut av1c_body = vec![0x81, 0x00, 0x00, 0x00];
    av1c_body.extend_from_slice(config);
    let av1c = make_box(b"av1C", &av1c_body);

    let mut entry_body = vec![0u8; 78];
    entry_body.extend_from_slice(&av1c);
    entry_body.extend_from_slice(extra_props);
    make_box(b"av01", &entry_body)
}

fn make_stsd(entry: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + entry.len());
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(entry);
    make_box(b"stsd", &body)
}

fn make_stsz_variable(sizes: &[u32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(12 + sizes.len() * 4);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    for size in sizes {
        body.extend_from_slice(&size.to_be_bytes());
    }
    make_box(b"stsz", &body)
}

fn make_stsz_fixed(sample_size: u32, sample_count: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&sample_size.to_be_bytes());
    body.extend_from_slice(&sample_count.to_be_bytes());
    make_box(b"stsz", &body)
}

fn make_stz2(field_size: u8, sample_count: u32, sample_bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(12 + sample_bytes.len());
    body.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, field_size]);
    body.extend_from_slice(&sample_count.to_be_bytes());
    body.extend_from_slice(sample_bytes);
    make_box(b"stz2", &body)
}

fn make_stco(offsets: &[u32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + offsets.len() * 4);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for offset in offsets {
        body.extend_from_slice(&offset.to_be_bytes());
    }
    make_box(b"stco", &body)
}

fn make_co64(offsets: &[u64]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + offsets.len() * 8);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
    for offset in offsets {
        body.extend_from_slice(&offset.to_be_bytes());
    }
    make_box(b"co64", &body)
}

struct TrackSpec<'a> {
    tkhd_version: u8,
    id: u32,
    tref: Vec<u8>,
    stsc: Vec<u8>,
    stsd: Vec<u8>,
    sizes: Vec<u8>,
    chunks: Vec<u8>,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn make_trak(spec: &TrackSpec<'_>) -> Vec<u8> {
    let mut stbl = Vec::new();
    stbl.extend_from_slice(&spec.stsc);
    stbl.extend_from_slice(&spec.stsd);
    stbl.extend_from_slice(&spec.sizes);
    stbl.extend_from_slice(&spec.chunks);
    let minf = make_box(b"minf", &make_box(b"stbl", &stbl));
    let mdia = make_box(b"mdia", &minf);
    let mut trak_body = make_tkhd(spec.tkhd_version, spec.id);
    if !spec.tref.is_empty() {
        trak_body.extend_from_slice(&make_box(b"tref", &spec.tref));
    }
    trak_body.extend_from_slice(&mdia);
    make_box(b"trak", &trak_body)
}

fn assemble_file(ftyp: &[u8], traks: &[Vec<u8>], mdat_payload: &[u8]) -> (Vec<u8>, usize) {
    let mut moov_body = Vec::new();
    for trak in traks {
        moov_body.extend_from_slice(trak);
    }
    let moov = make_box(b"moov", &moov_body);
    let mdat_payload_offset = ftyp.len() + moov.len() + 8;
    let mut file = Vec::with_capacity(mdat_payload_offset + mdat_payload.len());
    file.extend_from_slice(ftyp);
    file.extend_from_slice(&moov);
    file.extend_from_slice(&make_box(b"mdat", mdat_payload));
    (file, mdat_payload_offset)
}

fn build_single_track_file(
    tkhd_version: u8,
    config: &[u8],
    sample: &[u8],
    use_co64: bool,
    sizes_box: impl Fn(usize) -> Vec<u8>,
) -> Vec<u8> {
    let ftyp = make_ftyp(b"avis", 0, &[*b"avif"]);
    let stsc = make_stsc(1, 1, 1, 1);
    let stsd = make_stsd(&make_av01_entry(config, &[]));
    let sizes = sizes_box(sample.len());
    let dummy_chunks = if use_co64 {
        make_co64(&[0])
    } else {
        make_stco(&[0])
    };
    let dummy_trak = make_trak(&TrackSpec {
        tkhd_version,
        id: 1,
        tref: Vec::new(),
        stsc: stsc.clone(),
        stsd: stsd.clone(),
        sizes: sizes.clone(),
        chunks: dummy_chunks,
        _marker: std::marker::PhantomData,
    });
    let (_, mdat_offset) = assemble_file(&ftyp, &[dummy_trak], sample);
    let chunks = if use_co64 {
        make_co64(&[mdat_offset as u64])
    } else {
        make_stco(&[mdat_offset as u32])
    };
    let trak = make_trak(&TrackSpec {
        tkhd_version,
        id: 1,
        tref: Vec::new(),
        stsc,
        stsd,
        sizes,
        chunks,
        _marker: std::marker::PhantomData,
    });
    let (file, _) = assemble_file(&ftyp, &[trak], sample);
    file
}

#[test]
fn is_avif_recognizes_major_and_compat_brands() {
    assert!(is_avif(&make_ftyp(b"avif", 0, &[])));
    assert!(is_avif(&make_ftyp(b"avis", 0, &[])));
    assert!(is_avif(&make_ftyp(b"mif1", 0, &[*b"heic", *b"avif"])));
    assert!(is_avif(&make_ftyp(b"mif1", 0, &[*b"avis"])));
}

#[test]
fn is_avif_rejects_non_avif_and_malformed_inputs() {
    assert!(!is_avif(&[]));
    assert!(!is_avif(b"short"));
    assert!(!is_avif(&make_ftyp(b"isom", 0, &[*b"mp41"])));
    assert!(!is_avif(&make_ftyp(b"mif1", 0, &[*b"heic", *b"miaf"])));
    assert!(!is_avif(&make_box(b"moov", &[])));

    let mut truncated_ftyp = make_ftyp(b"avif", 0, &[]);
    truncated_ftyp.pop();
    assert!(!is_avif(&truncated_ftyp));

    let corrupt_size = [0, 0, 0, 4, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f'];
    assert!(!is_avif(&corrupt_size));
}

#[test]
fn is_avif_matches_repo_fixtures() {
    for rel in [
        "avif/export_1788174887667.avif",
        "avif/export_loop1.avif",
        "avif/still_single_frame.avif",
    ] {
        let bytes = std::fs::read(repo_test_file(rel)).expect("read avif fixture");
        assert!(is_avif(&bytes), "expected is_avif true for {rel}");
    }
}

#[test]
fn first_frame_returns_none_without_moov() {
    let mut file = make_ftyp(b"avif", 0, &[]);
    file.extend_from_slice(&make_box(b"mdat", b"payload"));
    assert!(first_frame(&file).unwrap().is_none());
}

#[test]
fn first_frame_parses_stsz_variable_and_fixed_with_stco() {
    let config = b"\x0a\x0b";
    let sample = b"\x12\x34\x56\x78";

    let variable = build_single_track_file(0, config, sample, false, |len| {
        make_stsz_variable(&[len as u32])
    });
    let parsed = first_frame(&variable).unwrap().expect("parsed frame");
    let expected: Vec<u8> = config.iter().chain(sample.iter()).copied().collect();
    assert_eq!(parsed.primary_item.as_ref(), expected.as_slice());
    assert!(parsed.alpha_item.is_none());
    assert!(!parsed.premultiplied_alpha);

    let fixed = build_single_track_file(1, config, sample, false, |len| {
        make_stsz_fixed(len as u32, 1)
    });
    let parsed = first_frame(&fixed).unwrap().expect("parsed frame");
    assert_eq!(parsed.primary_item.as_ref(), expected.as_slice());
}

#[test]
fn first_frame_parses_co64_offsets() {
    let config = b"\xca\xfe";
    let sample = b"co64-sample";
    let file = build_single_track_file(0, config, sample, true, |len| {
        make_stsz_variable(&[len as u32])
    });
    let parsed = first_frame(&file).unwrap().expect("parsed frame");
    let expected: Vec<u8> = config.iter().chain(sample.iter()).copied().collect();
    assert_eq!(parsed.primary_item.as_ref(), expected.as_slice());
}

#[test]
fn first_frame_parses_stz2_field_sizes_and_rejects_invalid_width() {
    let config = b"\x01";

    let s4 = b"1234567890";
    let f4 = build_single_track_file(0, config, s4, false, |_| make_stz2(4, 1, &[0xA0]));
    let p4 = first_frame(&f4).unwrap().expect("stz2 4-bit");
    assert_eq!(p4.primary_item.as_ref(), &[&config[..], s4].concat()[..]);

    let s8 = b"eightbyt";
    let f8 = build_single_track_file(0, config, s8, false, |_| make_stz2(8, 1, &[8]));
    let p8 = first_frame(&f8).unwrap().expect("stz2 8-bit");
    assert_eq!(p8.primary_item.as_ref(), &[&config[..], s8].concat()[..]);

    let s16 = vec![0x55u8; 300];
    let f16 = build_single_track_file(0, config, &s16, false, |len| {
        make_stz2(16, 1, &(len as u16).to_be_bytes())
    });
    let p16 = first_frame(&f16).unwrap().expect("stz2 16-bit");
    assert_eq!(
        p16.primary_item.as_ref(),
        &[&config[..], s16.as_slice()].concat()[..]
    );

    let invalid = build_single_track_file(0, config, b"abc", false, |_| make_stz2(12, 1, &[3]));
    assert!(first_frame(&invalid).is_err());
}

#[test]
fn first_frame_pairs_alpha_track_and_premultiplied_flag() {
    let ftyp = make_ftyp(b"avis", 0, &[*b"avif"]);
    let color_cfg = b"\x01\x02";
    let color_sample = b"color-bytes";
    let alpha_cfg = b"\x03\x04";
    let alpha_sample = b"alpha!";
    let mut mdat_payload = Vec::new();
    mdat_payload.extend_from_slice(color_sample);
    mdat_payload.extend_from_slice(alpha_sample);

    let color_tref = make_box(b"prem", &[]);
    let alpha_tref = make_box(b"auxl", &7u32.to_be_bytes());
    let aux_c = make_box(b"auxC", b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0");
    let aux_i = make_box(b"auxi", b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0");

    for (aux_box, expect_alpha) in [(aux_c, true), (aux_i, true)] {
        let color_dummy = make_trak(&TrackSpec {
            tkhd_version: 0,
            id: 7,
            tref: color_tref.clone(),
            stsc: make_stsc(1, 1, 1, 1),
            stsd: make_stsd(&make_av01_entry(color_cfg, &[])),
            sizes: make_stsz_variable(&[color_sample.len() as u32]),
            chunks: make_stco(&[0]),
            _marker: std::marker::PhantomData,
        });
        let alpha_dummy = make_trak(&TrackSpec {
            tkhd_version: 0,
            id: 8,
            tref: alpha_tref.clone(),
            stsc: make_stsc(1, 1, 1, 1),
            stsd: make_stsd(&make_av01_entry(alpha_cfg, &aux_box)),
            sizes: make_stsz_variable(&[alpha_sample.len() as u32]),
            chunks: make_stco(&[0]),
            _marker: std::marker::PhantomData,
        });
        let (_, mdat_offset) = assemble_file(&ftyp, &[color_dummy, alpha_dummy], &mdat_payload);

        let color_trak = make_trak(&TrackSpec {
            tkhd_version: 0,
            id: 7,
            tref: color_tref.clone(),
            stsc: make_stsc(1, 1, 1, 1),
            stsd: make_stsd(&make_av01_entry(color_cfg, &[])),
            sizes: make_stsz_variable(&[color_sample.len() as u32]),
            chunks: make_stco(&[mdat_offset as u32]),
            _marker: std::marker::PhantomData,
        });
        let alpha_trak = make_trak(&TrackSpec {
            tkhd_version: 0,
            id: 8,
            tref: alpha_tref.clone(),
            stsc: make_stsc(1, 1, 1, 1),
            stsd: make_stsd(&make_av01_entry(alpha_cfg, &aux_box)),
            sizes: make_stsz_variable(&[alpha_sample.len() as u32]),
            chunks: make_stco(&[(mdat_offset + color_sample.len()) as u32]),
            _marker: std::marker::PhantomData,
        });
        let (file, _) = assemble_file(&ftyp, &[color_trak, alpha_trak], &mdat_payload);
        let parsed = first_frame(&file).unwrap().expect("parsed with alpha");
        assert_eq!(
            parsed.primary_item.as_ref(),
            &[&color_cfg[..], &color_sample[..]].concat()[..]
        );
        assert!(parsed.premultiplied_alpha);
        assert_eq!(parsed.alpha_item.is_some(), expect_alpha);
        assert_eq!(
            parsed.alpha_item.as_deref(),
            Some(&[&alpha_cfg[..], &alpha_sample[..]].concat()[..])
        );
    }
}

#[test]
fn first_frame_ignores_mismatched_alpha_ref_and_rejects_unreadable_tracks() {
    let ftyp = make_ftyp(b"avis", 0, &[*b"avif"]);
    let empty_moov = [ftyp.as_slice(), &make_box(b"moov", &[])].concat();
    let err = first_frame(&empty_moov).unwrap_err();
    assert_eq!(err, "AVIF sequence contains no readable AV1 image track.");

    let non_av01 = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 1,
        tref: Vec::new(),
        stsc: make_stsc(1, 1, 1, 1),
        stsd: make_stsd(&make_box(b"hvc1", &[0u8; 78])),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[0]),
        _marker: std::marker::PhantomData,
    });
    let (file, _) = assemble_file(&ftyp, &[non_av01], b"1234");
    assert!(first_frame(&file).is_err());

    let bad_stsc_first_chunk = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 1,
        tref: Vec::new(),
        stsc: make_stsc(1, 2, 1, 1),
        stsd: make_stsd(&make_av01_entry(b"\x01", &[])),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[0]),
        _marker: std::marker::PhantomData,
    });
    let (file, _) = assemble_file(&ftyp, &[bad_stsc_first_chunk], b"1234");
    assert!(first_frame(&file).is_err());

    let bad_stsc_empty = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 1,
        tref: Vec::new(),
        stsc: make_stsc(0, 1, 1, 1),
        stsd: make_stsd(&make_av01_entry(b"\x01", &[])),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[0]),
        _marker: std::marker::PhantomData,
    });
    let (file, _) = assemble_file(&ftyp, &[bad_stsc_empty], b"1234");
    assert!(first_frame(&file).is_err());

    let oob_offset = build_single_track_file(0, b"\x01", b"abcd", false, |_| {
        make_stsz_variable(&[9999])
    });
    assert!(first_frame(&oob_offset).is_err());

    let aux_c = make_box(b"auxC", b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0");
    let color_dummy = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 1,
        tref: Vec::new(),
        stsc: make_stsc(1, 1, 1, 1),
        stsd: make_stsd(&make_av01_entry(b"\x01", &[])),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[0]),
        _marker: std::marker::PhantomData,
    });
    let wrong_alpha_dummy = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 2,
        tref: make_box(b"auxl", &99u32.to_be_bytes()),
        stsc: make_stsc(1, 1, 1, 1),
        stsd: make_stsd(&make_av01_entry(b"\x02", &aux_c)),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[0]),
        _marker: std::marker::PhantomData,
    });
    let (_, mdat_offset) = assemble_file(&ftyp, &[color_dummy, wrong_alpha_dummy], b"12345678");
    let color_trak = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 1,
        tref: Vec::new(),
        stsc: make_stsc(1, 1, 1, 1),
        stsd: make_stsd(&make_av01_entry(b"\x01", &[])),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[mdat_offset as u32]),
        _marker: std::marker::PhantomData,
    });
    let wrong_alpha_trak = make_trak(&TrackSpec {
        tkhd_version: 0,
        id: 2,
        tref: make_box(b"auxl", &99u32.to_be_bytes()),
        stsc: make_stsc(1, 1, 1, 1),
        stsd: make_stsd(&make_av01_entry(b"\x02", &aux_c)),
        sizes: make_stsz_variable(&[4]),
        chunks: make_stco(&[(mdat_offset + 4) as u32]),
        _marker: std::marker::PhantomData,
    });
    let (file, _) = assemble_file(&ftyp, &[color_trak, wrong_alpha_trak], b"12345678");
    let parsed = first_frame(&file).unwrap().expect("color track parsed");
    assert!(parsed.alpha_item.is_none());
}

#[test]
fn first_frame_parses_repo_avif_fixtures() {
    for rel in [
        "avif/export_1788174887667.avif",
        "avif/export_loop1.avif",
    ] {
        let bytes = std::fs::read(repo_test_file(rel)).expect("read animated avif fixture");
        let parsed = first_frame(&bytes)
            .expect("parse animated avif")
            .expect("expected moov sequence");
        assert!(!parsed.primary_item.is_empty(), "{rel}");
    }

    let still = std::fs::read(repo_test_file("avif/still_single_frame.avif"))
        .expect("read still avif fixture");
    let _ = first_frame(&still).expect("still avif should not error");
}
