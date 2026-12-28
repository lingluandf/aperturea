use std::io::Cursor;
use std::sync::Arc;

use image::{ImageBuffer, ImageFormat, Rgb};
use lumaview_codec::analyze::{
    build_clipping_overlay, build_focus_peaking_overlay, compute_histogram, compute_sharpness_score,
};
use lumaview_codec::raw_preview::{
    ContainerOrientation, export_embedded_jpg_to_temp, extract_embedded_preview_bytes,
};
use lumaview_codec::transform::{apply_transform_bgra, crop_roi_bgra};
use lumaview_codec::{CodecError, ColorSpaceInfo, DecodeSource, DecodedFrame};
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
    let small_jpg = make_jpeg_bytes(160, 120, [20, 20, 20]);
    let large_jpg = make_jpeg_bytes(1600, 1200, [40, 120, 200]);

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
    out.extend_from_slice(&large_jpg);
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
    assert!(matches!(res, Err(CodecError::NoEmbeddedPreview | CodecError::MalformedContainer(_))));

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
    assert!(s1 > s2 + 10.0, "checkerboard sharpness {s1} must far exceed flat {s2}");

    let hist = compute_histogram(&sharp_frame);
    assert!(hist.luma[0] > 0 && hist.luma[255] > 0);

    let peak = build_focus_peaking_overlay(&sharp_frame, 0.5, [0, 255, 0, 200]);
    assert!(peak.chunks_exact(4).any(|px| px[3] > 0));

    let clip = build_clipping_overlay(&sharp_frame);
    assert!(clip.chunks_exact(4).any(|px| px[3] > 0));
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
