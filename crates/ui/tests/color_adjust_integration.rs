use std::sync::Arc;

use lumaview_adjust::{AdjustmentParams, RenderQuality, apply_adjustments};
use lumaview_codec::transform::{
    resolve_unique_export_path, save_visible_image_safe, save_visible_image_with_quality,
};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};
use lumaview_core::config::sanitize_subfolder_name;

fn test_frame() -> DecodedFrame {
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u8 {
        for x in 0..16u8 {
            pixels.extend_from_slice(&[40 + x * 4, 80 + y * 4, 120 + x * 2, 255]);
        }
    }
    DecodedFrame {
        width: 16,
        height: 16,
        orig_width: 16,
        orig_height: 16,
        bgra_pixels: Arc::new(pixels),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    }
}

#[test]
fn adjusted_frame_is_rendered_and_exported_atomically() {
    let source = test_frame();
    let params = AdjustmentParams {
        exposure: 1.0,
        contrast: 12.0,
        dehaze: 25.0,
        clarity: 15.0,
        ..AdjustmentParams::default()
    };
    let adjusted = apply_adjustments(&source, &params, RenderQuality::Preview, None).unwrap();
    assert_ne!(adjusted.bgra_pixels.as_ref(), source.bgra_pixels.as_ref());
    let full = apply_adjustments(&source, &params, RenderQuality::Full, None).unwrap();
    assert_eq!((full.width, full.height), (source.width, source.height));

    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("adjusted.jpg");
    save_visible_image_with_quality(&full, &dest, 95).unwrap();
    assert!(dest.is_file());
    assert!(dest.metadata().unwrap().len() > 0);
    // Ensure no temporary files remain in target directory
    let leftover_tmp = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains("lumaview_tmp"));
    assert!(!leftover_tmp, "temporary export file leaked");
}

#[test]
fn export_refuses_to_overwrite_original_and_resolves_unique_names() {
    let dir = tempfile::tempdir().unwrap();
    let orig = dir.path().join("DSC0001.jpg");
    std::fs::write(&orig, b"original-raw-bytes").unwrap();

    let frame = test_frame();
    // Overwriting the original file must be rejected cleanly
    let err = save_visible_image_safe(&frame, &orig, &orig, 95).unwrap_err();
    assert!(err.to_string().contains("禁止直接覆盖原图"));
    assert_eq!(std::fs::read(&orig).unwrap(), b"original-raw-bytes");

    // Unique path resolution produces -adjusted, -adjusted_1, -adjusted_2
    let p0 = resolve_unique_export_path(dir.path(), "DSC0001", "jpg");
    assert_eq!(p0.file_name().unwrap(), "DSC0001-adjusted.jpg");
    save_visible_image_safe(&frame, &orig, &p0, 95).unwrap();

    let p1 = resolve_unique_export_path(dir.path(), "DSC0001", "jpg");
    assert_eq!(p1.file_name().unwrap(), "DSC0001-adjusted_1.jpg");
    save_visible_image_safe(&frame, &orig, &p1, 95).unwrap();

    let p2 = resolve_unique_export_path(dir.path(), "DSC0001", "jpg");
    assert_eq!(p2.file_name().unwrap(), "DSC0001-adjusted_2.jpg");
}

#[test]
fn subfolder_name_sanitization_blocks_traversal() {
    assert_eq!(sanitize_subfolder_name("../evil/..\\dir:*?"), "evildir");
    assert_eq!(sanitize_subfolder_name("   ...   "), "Aperturea 调色导出");
    assert_eq!(sanitize_subfolder_name("LumaView 调色"), "LumaView 调色");
}
