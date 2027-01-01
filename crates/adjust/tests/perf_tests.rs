use std::sync::Arc;
use std::time::Instant;

use lumaview_adjust::{
    AdjustmentParams, AutoContext, RenderQuality, apply_adjustments, auto_adjust,
    run_local_adaptive_lut,
};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};

fn make_2560_frame() -> DecodedFrame {
    let w = 2560u32;
    let h = 1707u32;
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        let yf = (y * 255 / h) as u8;
        let row = &mut bgra[(y as usize) * (w as usize) * 4..((y + 1) as usize) * (w as usize) * 4];
        for x in 0..w {
            let xf = (x * 255 / w) as u8;
            let i = (x as usize) * 4;
            row[i] = xf.wrapping_add(30);
            row[i + 1] = yf.wrapping_add(40);
            row[i + 2] = xf ^ yf;
            row[i + 3] = 255;
        }
    }
    DecodedFrame {
        width: w,
        height: h,
        orig_width: 6000,
        orig_height: 4000,
        bgra_pixels: Arc::new(bgra),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    }
}

#[test]
fn perf_2560_preview_and_auto_budget() {
    let frame = make_2560_frame();

    // Warm up rayon pool
    let global_params = AdjustmentParams {
        temperature: 18.0,
        tint: -6.0,
        exposure: 0.45,
        contrast: 22.0,
        whites: 12.0,
        blacks: -8.0,
        vibrance: 24.0,
        saturation: 5.0,
        ..Default::default()
    };
    let _ = apply_adjustments(&frame, &global_params, RenderQuality::Preview, None).unwrap();

    let t0 = Instant::now();
    let _ = apply_adjustments(&frame, &global_params, RenderQuality::Preview, None).unwrap();
    let global_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let local_params = AdjustmentParams {
        highlights: -30.0,
        shadows: 35.0,
        clarity: 25.0,
        ..global_params.clone()
    };
    let t1 = Instant::now();
    let _ = apply_adjustments(&frame, &local_params, RenderQuality::Preview, None).unwrap();
    let local_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let dehaze_params = AdjustmentParams {
        dehaze: 45.0,
        ..local_params.clone()
    };
    let t2 = Instant::now();
    let _ = apply_adjustments(&frame, &dehaze_params, RenderQuality::Preview, None).unwrap();
    let dehaze_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = Instant::now();
    let report = auto_adjust(&frame, &AutoContext::default()).unwrap();
    let auto_ms = t3.elapsed().as_secs_f64() * 1000.0;

    // Warm SourceSpatialCache pass: dragging a slider on the same photo must reuse Guided Filter + Dehaze caches
    let warm_params = AdjustmentParams {
        exposure: 0.65,
        ..dehaze_params.clone()
    };
    let t4 = Instant::now();
    let _ = apply_adjustments(&frame, &warm_params, RenderQuality::Preview, None).unwrap();
    let warm_ms = t4.elapsed().as_secs_f64() * 1000.0;

    let t5 = Instant::now();
    let (_, adaptive_profile) = run_local_adaptive_lut(&frame, &AutoContext::default()).unwrap();
    let adaptive_ms = t5.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "[2560x1707 perf] global_lut={global_ms:.2}ms | global+local(cold)={local_ms:.2}ms | +dehaze(cold)={dehaze_ms:.2}ms | warm_drag={warm_ms:.2}ms | auto={auto_ms:.2}ms | adaptive_lut={adaptive_ms:.2}ms (scene={:?}, profile={})",
        report.scene_class, adaptive_profile
    );

    // Enforce tight budget in release builds; debug builds only verify completion
    if !cfg!(debug_assertions) {
        assert!(
            global_ms < 25.0,
            "2560px global LUT preview exceeded budget: {global_ms:.2}ms"
        );
        assert!(
            auto_ms < 30.0,
            "2560px auto_adjust exceeded budget: {auto_ms:.2}ms"
        );
        assert!(
            adaptive_ms < 30.0,
            "2560px adaptive_lut exceeded budget: {adaptive_ms:.2}ms"
        );
    }
}
