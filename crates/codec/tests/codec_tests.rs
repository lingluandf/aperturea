use std::io::Cursor;
use std::sync::Arc;

use image::{ImageBuffer, ImageFormat, Rgb};
use lumaview_codec::analyze::{
    build_clipping_overlay, build_focus_peaking_overlay, compute_histogram, compute_sharpness_score,
};
use lumaview_codec::raster::{apply_orientation_to_frame, decode_display_frame, decode_thumbnail};
use lumaview_codec::raw_preview::{
    ContainerOrientation, export_embedded_jpg_to_temp, extract_embedded_preview_bytes,
};
use lumaview_codec::transform::{apply_transform_bgra, crop_roi_bgra};
use lumaview_codec::{CodecError, ColorSpaceInfo, DecodeMode, DecodeSource, DecodedFrame};
use lumaview_core::state::TransformState;

fn make_jpeg_bytes(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let v = ((x + y) % 32) as u8;
        *px = Rgb([
            color[0].saturating_add(v),
            color[1].saturating_add(v / 2),
            color[2],
        ]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Jpeg).unwrap();
    buf.into_inner()
}

/// Insert a minimal APP1 EXIF block with Orientation tag into a JPEG stream (for RAF test).
fn inject_jpeg_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II"); // little-endian
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at 8
    tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
    tiff.extend_from_slice(&0x0112u16.to_le_bytes()); // Orientation tag
    tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_le_bytes()); // count
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&0u16.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let seg_len = (payload.len() + 2) as u16;

    let mut out = Vec::with_capacity(jpeg.len() + payload.len() + 4);
    out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// Build a synthetic little-endian TIFF/NEF-like container with a tiny 160x120 thumbnail in IFD0
/// and a high-res 1600x1200 preview JPEG in IFD1, plus outer Orientation=6 (90° CW).
fn make_synthetic_nef(orientation: u16) -> Vec<u8> {
    let large_jpg = make_jpeg_bytes(1600, 1200, [40, 120, 200]);
    nef_with_preview(orientation, &large_jpg)
}

fn nef_with_preview(orientation: u16, large_jpg: &[u8]) -> Vec<u8> {
    let small_jpg = make_jpeg_bytes(160, 120, [20, 20, 20]);

    // Header (8) + IFD0 (2 + 3*12 + 4 = 42) + IFD1 (2 + 2*12 + 4 = 30) = 80
    let ifd0_off: u32 = 8;
    let ifd1_off: u32 = 50;
    let small_off: u32 = 80;
    let large_off: u32 = small_off + small_jpg.len() as u32;

    let mut out = Vec::new();
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd0_off.to_le_bytes());

    // IFD0: Orientation (0x0112), JPEGInterchangeFormat (0x0201), JPEGInterchangeFormatLength (0x0202)
    out.extend_from_slice(&3u16.to_le_bytes());
    let push_entry = |buf: &mut Vec<u8>, tag: u16, ty: u16, cnt: u32, val: u32| {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&cnt.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    };
    push_entry(&mut out, 0x0112, 3, 1, orientation as u32);
    push_entry(&mut out, 0x0201, 4, 1, small_off);
    push_entry(&mut out, 0x0202, 4, 1, small_jpg.len() as u32);
    out.extend_from_slice(&ifd1_off.to_le_bytes()); // next IFD -> IFD1

    // IFD1: large preview JPEG
    out.extend_from_slice(&2u16.to_le_bytes());
    push_entry(&mut out, 0x0201, 4, 1, large_off);
    push_entry(&mut out, 0x0202, 4, 1, large_jpg.len() as u32);
    out.extend_from_slice(&0u32.to_le_bytes());

    assert_eq!(out.len(), small_off as usize);
    out.extend_from_slice(&small_jpg);
    out.extend_from_slice(large_jpg);
    out
}

/// Build a synthetic Canon CR3 ISOBMFF file containing a PRVW box with embedded JPEG.
fn make_synthetic_cr3() -> Vec<u8> {
    let preview = make_jpeg_bytes(1620, 1080, [180, 60, 40]);
    let mut prvw_payload = Vec::new();
    // PRVW header: 4 bytes version/flags + 2 unknown + 2 width + 2 height + 2 unknown + 4 jpeg_len
    prvw_payload.extend_from_slice(&[0u8; 6]);
    prvw_payload.extend_from_slice(&1620u16.to_be_bytes());
    prvw_payload.extend_from_slice(&1080u16.to_be_bytes());
    prvw_payload.extend_from_slice(&0u16.to_be_bytes());
    prvw_payload.extend_from_slice(&(preview.len() as u32).to_be_bytes());
    prvw_payload.extend_from_slice(&preview);

    let mut prvw_box = Vec::new();
    prvw_box.extend_from_slice(&((8 + prvw_payload.len()) as u32).to_be_bytes());
    prvw_box.extend_from_slice(b"PRVW");
    prvw_box.extend_from_slice(&prvw_payload);

    // Wrap PRVW inside a uuid box with Canon preview UUID (eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16)
    let canon_prvw_uuid: [u8; 16] = [
        0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d,
        0x16,
    ];
    let mut uuid_box = Vec::new();
    uuid_box.extend_from_slice(&((8 + 16 + 8 + prvw_box.len()) as u32).to_be_bytes());
    uuid_box.extend_from_slice(b"uuid");
    uuid_box.extend_from_slice(&canon_prvw_uuid);
    uuid_box.extend_from_slice(&[0u8; 8]); // 8-byte padding before child boxes in Canon PRVW uuid
    uuid_box.extend_from_slice(&prvw_box);

    // ftyp box: crx
    let mut out = Vec::new();
    out.extend_from_slice(&24u32.to_be_bytes());
    out.extend_from_slice(b"ftyp");
    out.extend_from_slice(b"crx ");
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(b"crx isom");
    out.extend_from_slice(&uuid_box);
    out
}

/// Build a synthetic Fujifilm RAF container with inner EXIF Orientation=6 (90° CW).
fn make_synthetic_raf(inner_orientation: u16) -> Vec<u8> {
    let raw_jpg = make_jpeg_bytes(1600, 1066, [50, 160, 90]);
    let oriented_jpg = inject_jpeg_exif_orientation(&raw_jpg, inner_orientation);
    let mut out = vec![0u8; 0x94];
    out[0..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
    let jpg_off = 0x94u32;
    let jpg_len = oriented_jpg.len() as u32;
    out[0x54..0x58].copy_from_slice(&jpg_off.to_be_bytes());
    out[0x58..0x5C].copy_from_slice(&jpg_len.to_be_bytes());
    out.extend_from_slice(&oriented_jpg);
    out
}

#[test]
fn exif_transforms_preserve_pixel_order_and_oriented_original_dimensions() {
    let frame = DecodedFrame {
        width: 2,
        height: 3,
        orig_width: 20,
        orig_height: 30,
        bgra_pixels: Arc::new((1..=6).flat_map(|n| [n, 0, 0, 255]).collect()),
        source: DecodeSource::RawFullSensor,
        color_space: ColorSpaceInfo::Srgb,
    };
    for (tag, pixels) in [
        (1, [1, 2, 3, 4, 5, 6]),
        (2, [2, 1, 4, 3, 6, 5]),
        (3, [6, 5, 4, 3, 2, 1]),
        (4, [5, 6, 3, 4, 1, 2]),
        (5, [1, 3, 5, 2, 4, 6]),
        (6, [5, 3, 1, 6, 4, 2]),
        (7, [6, 4, 2, 5, 3, 1]),
        (8, [2, 4, 6, 1, 3, 5]),
    ] {
        let result =
            apply_orientation_to_frame(frame.clone(), ContainerOrientation::from_exif(tag));
        let expected = if tag < 5 { (2, 3) } else { (3, 2) };
        assert_eq!((result.width, result.height), expected);
        assert_eq!(
            (result.orig_width, result.orig_height),
            (expected.0 * 10, expected.1 * 10)
        );
        assert!(
            result.bgra_pixels.iter().step_by(4).copied().eq(pixels),
            "tag {tag}"
        );
    }
}

#[test]
fn jpeg_thumbnail_preserves_exif_and_original_size_at_reduced_scales() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("portrait.JPG");
    let jpg = inject_jpeg_exif_orientation(&make_jpeg_bytes(800, 480, [25, 75, 125]), 6);
    std::fs::write(&path, jpg).unwrap();
    for (edge, expected) in [
        (80, (48, 80)),
        (200, (120, 200)),
        (400, (240, 400)),
        (0, (480, 800)),
    ] {
        let frame = decode_thumbnail(&path, edge).unwrap();
        assert_eq!((frame.width, frame.height), expected);
        assert_eq!((frame.orig_width, frame.orig_height), (480, 800));
        assert_eq!(frame.source, DecodeSource::Raster);
        let pixel = &frame.bgra_pixels[..4];
        assert!(pixel[0] > pixel[1] && pixel[1] > pixel[2]);
        assert_eq!(pixel[3], 255);
    }
}

#[test]
fn raw_thumbnail_matches_display_with_inner_and_outer_orientation_tags() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("portrait.NEF");
    let jpg = inject_jpeg_exif_orientation(&make_jpeg_bytes(320, 200, [25, 75, 125]), 6);
    // Invalid/missing outer tag falls back to JPEG. Valid outer tags win, including Normal.
    for (outer, expected, small) in [
        (0, (200, 320), (50, 80)),
        (1, (320, 200), (80, 50)),
        (6, (200, 320), (50, 80)),
        (8, (200, 320), (50, 80)),
    ] {
        std::fs::write(&path, nef_with_preview(outer, &jpg)).unwrap();
        let display = decode_display_frame(&path, 0, None, DecodeMode::FastPreview).unwrap();
        let thumb = decode_thumbnail(&path, 80).unwrap();
        assert_eq!((display.width, display.height), expected);
        assert_eq!((thumb.orig_width, thumb.orig_height), expected);
        assert_eq!((thumb.width, thumb.height), small);
        assert_eq!(thumb.source, DecodeSource::RawEmbeddedJpg);
        let exported = export_embedded_jpg_to_temp(&path, tmp.path()).unwrap();
        let exported_frame =
            decode_display_frame(&exported, 0, None, DecodeMode::FastPreview).unwrap();
        assert_eq!((exported_frame.width, exported_frame.height), expected);
    }
}

#[test]
fn test_tiff_container_skips_160px_thumb_and_picks_highres_preview_with_outer_orientation() {
    let nef = make_synthetic_nef(6);
    let extracted = extract_embedded_preview_bytes(&nef, "nef").unwrap();
    assert_eq!(extracted.orientation, ContainerOrientation::Rotate90);
    assert!(!extracted.exif_in_jpeg);
    assert!(extracted.jpeg_dims.0 >= 1600 && extracted.jpeg_dims.1 >= 1200);
}

#[test]
fn test_cr3_isobmff_container_extracts_prvw_jpeg_with_orientation() {
    let cr3 = make_synthetic_cr3();
    let extracted = extract_embedded_preview_bytes(&cr3, "cr3").unwrap();
    assert_eq!(extracted.jpeg_dims, (1620, 1080));
    assert_eq!(&extracted.jpeg_bytes[0..2], &[0xFF, 0xD8]);
}

#[test]
fn test_raf_container_uses_inner_jpeg_orientation_without_double_rotation() {
    let raf = make_synthetic_raf(6);
    let extracted = extract_embedded_preview_bytes(&raf, "raf").unwrap();
    assert!(extracted.exif_in_jpeg);
    // Outer orientation must remain Normal so decoding inner EXIF does not rotate twice!
    assert_eq!(extracted.orientation, ContainerOrientation::Normal);

    let tmp = tempfile::tempdir().unwrap();
    let raf_path = tmp.path().join("DSCF0001.RAF");
    std::fs::write(&raf_path, &raf).unwrap();
    let frame = lumaview_codec::raster::decode_display_frame(
        &raf_path,
        2048,
        None,
        lumaview_codec::DecodeMode::FastPreview,
    )
    .unwrap();
    let thumb = decode_thumbnail(&raf_path, 240).unwrap();
    assert_eq!((thumb.width, thumb.height), (160, 240));
    assert_eq!((thumb.orig_width, thumb.orig_height), (1066, 1600));
    // 1600x1066 rotated 90° ONCE => portrait (width < height)
    assert!(
        frame.width < frame.height,
        "expected portrait after single 90° rotation, got {}x{}",
        frame.width,
        frame.height
    );
}

#[test]
fn test_malformed_and_cyclic_containers_return_error_without_panic_or_hang() {
    // Cyclic TIFF IFD pointing back to offset 8
    let mut cyclic = Vec::new();
    cyclic.extend_from_slice(b"II");
    cyclic.extend_from_slice(&42u16.to_le_bytes());
    cyclic.extend_from_slice(&8u32.to_le_bytes());
    cyclic.extend_from_slice(&0u16.to_le_bytes()); // 0 entries
    cyclic.extend_from_slice(&8u32.to_le_bytes()); // cyclic next_ifd = 8!
    let res = extract_embedded_preview_bytes(&cyclic, "nef");
    assert!(matches!(
        res,
        Err(CodecError::NoEmbeddedPreview | CodecError::MalformedContainer(_))
    ));

    // Truncated CR3 box
    let bad_cr3 = b"\x00\x00\x00\x00ftypcrx ";
    let res2 = extract_embedded_preview_bytes(bad_cr3, "cr3");
    assert!(res2.is_err());

    // Truncated RAF
    let bad_raf = b"FUJIFILMCCD-RAW ";
    let res3 = extract_embedded_preview_bytes(bad_raf, "raf");
    assert!(res3.is_err());
}

#[test]
fn test_simd_transform_mirror_flip_rotate_and_roi_crop() {
    // 2x3 BGRA image with distinct pixel markers
    let pixels = vec![
        1, 0, 0, 255, 2, 0, 0, 255, // row 0: [1, 2]
        3, 0, 0, 255, 4, 0, 0, 255, // row 1: [3, 4]
        5, 0, 0, 255, 6, 0, 0, 255, // row 2: [5, 6]
    ];
    let frame = DecodedFrame {
        width: 2,
        height: 3,
        orig_width: 2,
        orig_height: 3,
        bgra_pixels: Arc::new(pixels),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };

    let mut tr = TransformState::default();
    tr.toggle_flip_h();
    let mirrored = apply_transform_bgra(&frame, tr);
    assert_eq!(mirrored.width, 2);
    assert_eq!(mirrored.height, 3);
    assert_eq!(mirrored.bgra_pixels[0], 2);
    assert_eq!(mirrored.bgra_pixels[4], 1);

    let mut tr_rot = TransformState::default();
    tr_rot.rotate_cw();
    let rotated = apply_transform_bgra(&frame, tr_rot);
    assert_eq!((rotated.width, rotated.height), (3, 2));
    // Old bottom-left (5) becomes top-left after 90° CW
    assert_eq!(rotated.bgra_pixels[0], 5);

    let roi = crop_roi_bgra(&frame, 1, 1, 1, 2, 1, 2);
    assert_eq!((roi.width, roi.height), (1, 2));
    assert_eq!(roi.bgra_pixels[0], 4);
    assert_eq!(roi.bgra_pixels[4], 6);
}

#[test]
fn test_histogram_sharpness_focus_peaking_and_clipping_overlays() {
    let w = 64u32;
    let h = 64u32;
    let mut sharp = vec![0u8; (w * h * 4) as usize];
    let mut flat = vec![128u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            sharp[i] = v;
            sharp[i + 1] = v;
            sharp[i + 2] = v;
            sharp[i + 3] = 255;
            flat[i + 3] = 255;
        }
    }
    let sharp_frame = DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(sharp),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };
    let flat_frame = DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(flat),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };

    let s1 = compute_sharpness_score(&sharp_frame);
    let s2 = compute_sharpness_score(&flat_frame);
    assert!(
        s1 > s2 + 10.0,
        "checkerboard sharpness {s1} must far exceed flat {s2}"
    );

    let hist = compute_histogram(&sharp_frame);
    assert!(hist.luma[0] > 0 && hist.luma[255] > 0);

    let peak = build_focus_peaking_overlay(&sharp_frame, 0.5, [0, 255, 0, 200]);
    assert!(peak.as_chunks::<4>().0.iter().any(|px| px[3] > 0));

    let clip = build_clipping_overlay(&sharp_frame);
    assert!(clip.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
}

#[test]
fn test_export_embedded_jpg_to_temp_produces_valid_jpeg_with_unicode_path() {
    let tmp = tempfile::tempdir().unwrap();
    let nef_path = tmp.path().join("尼康测试_001.NEF");
    std::fs::write(&nef_path, make_synthetic_nef(6)).unwrap();

    let export_dir = tmp.path().join("exports");
    let jpg_out = export_embedded_jpg_to_temp(&nef_path, &export_dir).unwrap();
    assert!(jpg_out.exists());
    assert_eq!(jpg_out.extension().unwrap(), "jpg");
    let img = image::open(&jpg_out).unwrap();
    // Orientation 6 rotated 1600x1200 -> 1200x1600
    assert_eq!((img.width(), img.height()), (1200, 1600));
}

#[test]
fn test_nikon_makernote_nested_0x927c_bomb_terminates_fast_with_error() {
    // Craft a TIFF whose IFD contains 8 duplicate 0x927C Nikon Type-3 MakerNote entries
    // pointing to nested Nikon TIFF headers (depth 6 -> 8^6 = 262,144 visits without global budget).
    fn build_nested_nikon_layer(inner: Option<&[u8]>, fanout: usize) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at offset 8
        let entries = if inner.is_some() { fanout } else { 0 };
        buf.extend_from_slice(&(entries as u16).to_le_bytes());
        let data_off = (8 + 2 + entries * 12 + 4) as u32;
        if let Some(child) = inner {
            let mn_len = (10 + child.len()) as u32;
            for _ in 0..fanout {
                buf.extend_from_slice(&0x927Cu16.to_le_bytes()); // MakerNote
                buf.extend_from_slice(&7u16.to_le_bytes()); // UNDEFINED
                buf.extend_from_slice(&mn_len.to_le_bytes());
                buf.extend_from_slice(&data_off.to_le_bytes());
            }
            buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD
            buf.extend_from_slice(b"Nikon\0\x02\x10\x00\x00");
            buf.extend_from_slice(child);
        } else {
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
        buf
    }

    let mut layer = build_nested_nikon_layer(None, 0);
    for _ in 0..6 {
        layer = build_nested_nikon_layer(Some(&layer), 8);
    }

    let t0 = std::time::Instant::now();
    let res = extract_embedded_preview_bytes(&layer, "nef");
    let elapsed = t0.elapsed();
    assert!(
        matches!(res, Err(CodecError::MalformedContainer(_))),
        "nested Nikon 0x927C bomb must trigger global IFD budget MalformedContainer error, got {res:?} in {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(50),
        "global IFD budget must abort bomb in <50ms, took {elapsed:?}"
    );
}

#[test]
fn test_export_embedded_jpg_unique_atomic_dirs_prevent_same_stem_collision() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_a = tmp.path().join("cam_a");
    let dir_b = tmp.path().join("cam_b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    // Two different RAWs with the exact same stem DSC001.NEF (different orientations!)
    let raw_a = dir_a.join("DSC001.NEF");
    let raw_b = dir_b.join("DSC001.NEF");
    std::fs::write(&raw_a, make_synthetic_nef(1)).unwrap(); // 1600x1200 landscape
    std::fs::write(&raw_b, make_synthetic_nef(6)).unwrap(); // 1200x1600 portrait

    let export_dir = tmp.path().join("drag_exports");
    let out_a = export_embedded_jpg_to_temp(&raw_a, &export_dir).unwrap();
    let out_b = export_embedded_jpg_to_temp(&raw_b, &export_dir).unwrap();

    assert_ne!(
        out_a, out_b,
        "same-stem exports must live in unique subdirectories so Explorer async copy cannot be clobbered"
    );
    assert_eq!(out_a.file_name().unwrap(), "DSC001.jpg");
    assert_eq!(out_b.file_name().unwrap(), "DSC001.jpg");
    let img_a = image::open(&out_a).unwrap();
    let img_b = image::open(&out_b).unwrap();
    assert_eq!((img_a.width(), img_a.height()), (1600, 1200));
    assert_eq!((img_b.width(), img_b.height()), (1200, 1600));
}

#[test]
fn test_cr3_cmt1_cmt2_exif_metadata_extraction() {
    // Build a synthetic CR3 with moov -> uuid(CANON_META_UUID) -> CMT1 (Make/Model) + CMT2 (ISO/FNumber)
    let make_tiff_ascii = |tag: u16, text: &[u8]| -> Vec<u8> {
        let mut t = Vec::new();
        t.extend_from_slice(b"II");
        t.extend_from_slice(&42u16.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        let data_off = (8 + 2 + 12 + 4) as u32;
        t.extend_from_slice(&tag.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes()); // ASCII
        t.extend_from_slice(&(text.len() as u32).to_le_bytes());
        t.extend_from_slice(&data_off.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(text);
        t
    };
    let cmt1_tiff = make_tiff_ascii(0x0110, b"Canon EOS R5\0"); // Tag::Model
    let mut cmt2_tiff = Vec::new();
    cmt2_tiff.extend_from_slice(b"II");
    cmt2_tiff.extend_from_slice(&42u16.to_le_bytes());
    cmt2_tiff.extend_from_slice(&8u32.to_le_bytes());
    cmt2_tiff.extend_from_slice(&1u16.to_le_bytes());
    cmt2_tiff.extend_from_slice(&0x8827u16.to_le_bytes()); // ISO (PhotographicSensitivity)
    cmt2_tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    cmt2_tiff.extend_from_slice(&1u32.to_le_bytes());
    cmt2_tiff.extend_from_slice(&800u16.to_le_bytes());
    cmt2_tiff.extend_from_slice(&0u16.to_le_bytes());
    cmt2_tiff.extend_from_slice(&0u32.to_le_bytes());

    let wrap_box = |fourcc: &[u8; 4], payload: &[u8]| -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        b.extend_from_slice(fourcc);
        b.extend_from_slice(payload);
        b
    };

    let cmt1_box = wrap_box(b"CMT1", &cmt1_tiff);
    let cmt2_box = wrap_box(b"CMT2", &cmt2_tiff);
    let canon_meta_uuid: [u8; 16] = [
        0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a,
        0x48,
    ];
    let mut uuid_payload = canon_meta_uuid.to_vec();
    uuid_payload.extend_from_slice(&cmt1_box);
    uuid_payload.extend_from_slice(&cmt2_box);
    let uuid_box = wrap_box(b"uuid", &uuid_payload);
    let moov_box = wrap_box(b"moov", &uuid_box);

    let mut cr3 = make_synthetic_cr3();
    cr3.extend_from_slice(&moov_box);

    let tmp = tempfile::tempdir().unwrap();
    let cr3_path = tmp.path().join("EOS_R5_001.CR3");
    std::fs::write(&cr3_path, &cr3).unwrap();

    let meta = lumaview_codec::metadata::extract_metadata(&cr3_path);
    assert_eq!(meta.camera_model.as_deref(), Some("Canon EOS R5"));
    assert_eq!(meta.iso, Some(800));
}

#[test]
fn test_tiff_exif_orientation_applied_in_generic_raster() {
    // Write a 40x20 uncompressed RGB TIFF with EXIF Orientation=6 (90° CW) -> must decode as 20x40 portrait
    let tmp = tempfile::tempdir().unwrap();
    let tiff_path = tmp.path().join("rotated.tif");
    let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(40, 20);
    for px in img.pixels_mut() {
        *px = Rgb([100, 150, 200]);
    }
    img.save_with_format(&tiff_path, ImageFormat::Tiff).unwrap();
    // Inject Orientation=6 tag into the TIFF IFD0 cleanly using exif-readable TIFF bytes
    let mut tiff_bytes = std::fs::read(&tiff_path).unwrap();
    // Build a valid minimal uncompressed 40x20 RGB TIFF with Orientation=6 directly
    let pixel_data = vec![128u8; 40 * 20 * 3];
    let mut raw_tif = Vec::new();
    raw_tif.extend_from_slice(b"II");
    raw_tif.extend_from_slice(&42u16.to_le_bytes());
    raw_tif.extend_from_slice(&8u32.to_le_bytes());
    let num_entries: u16 = 9;
    raw_tif.extend_from_slice(&num_entries.to_le_bytes());
    let bps_off = (8 + 2 + (num_entries as usize) * 12 + 4) as u32;
    let strip_off = bps_off + 6;
    let push_e = |buf: &mut Vec<u8>, tag: u16, ty: u16, cnt: u32, val: u32| {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&cnt.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    };
    push_e(&mut raw_tif, 256, 4, 1, 40); // ImageWidth
    push_e(&mut raw_tif, 257, 4, 1, 20); // ImageLength
    push_e(&mut raw_tif, 258, 3, 3, bps_off); // BitsPerSample = [8,8,8]
    push_e(&mut raw_tif, 259, 3, 1, 1); // Compression = None
    push_e(&mut raw_tif, 262, 3, 1, 2); // Photometric = RGB
    push_e(&mut raw_tif, 273, 4, 1, strip_off); // StripOffsets
    push_e(&mut raw_tif, 274, 3, 1, 6); // Orientation = 6 (90° CW)
    push_e(&mut raw_tif, 277, 3, 1, 3); // SamplesPerPixel = 3
    push_e(&mut raw_tif, 279, 4, 1, pixel_data.len() as u32); // StripByteCounts
    raw_tif.extend_from_slice(&0u32.to_le_bytes()); // next IFD
    raw_tif.extend_from_slice(&8u16.to_le_bytes());
    raw_tif.extend_from_slice(&8u16.to_le_bytes());
    raw_tif.extend_from_slice(&8u16.to_le_bytes());
    raw_tif.extend_from_slice(&pixel_data);
    tiff_bytes.clear();
    tiff_bytes.extend_from_slice(&raw_tif);
    std::fs::write(&tiff_path, &tiff_bytes).unwrap();

    let frame = lumaview_codec::raster::decode_display_frame(
        &tiff_path,
        2048,
        None,
        lumaview_codec::DecodeMode::FastPreview,
    )
    .unwrap();
    assert_eq!(
        (frame.width, frame.height),
        (20, 40),
        "TIFF with EXIF Orientation=6 must decode rotated 90° CW"
    );
}

#[test]
fn test_crop_roi_bgra_handles_zero_dimension_frame_without_panic() {
    let empty = DecodedFrame {
        width: 0,
        height: 0,
        orig_width: 0,
        orig_height: 0,
        bgra_pixels: Arc::new(Vec::new()),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    };
    let res = crop_roi_bgra(&empty, 0, 0, 10, 10, 10, 10);
    assert_eq!((res.width, res.height), (0, 0));
}

#[test]
fn test_video_thumbnail_and_frame_decode_preserve_true_original_dimensions() {
    let tmp = tempfile::tempdir().unwrap();
    let video = tmp.path().join("cam_640x360.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=teal:s=640x360:d=0.5:r=15",
            "-pix_fmt",
            "yuv420p",
            "-y",
        ])
        .arg(&video)
        .status()
        .expect("ffmpeg must run");
    assert!(status.success());

    let thumb = lumaview_codec::raster::decode_thumbnail(&video, 256).unwrap();
    assert_eq!(thumb.width, 256);
    assert_eq!(thumb.height, 144);
    assert_eq!(
        (thumb.orig_width, thumb.orig_height),
        (640, 360),
        "video thumbnail must retain true native video resolution"
    );

    let poster = lumaview_codec::raster::decode_display_frame_at(&video, 1920, 120).unwrap();
    assert_eq!((poster.width, poster.height), (640, 360));
    assert_eq!((poster.orig_width, poster.orig_height), (640, 360));
}
