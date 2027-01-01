//! Comprehensive unit tests for all 4 NPU Pro Studio pillars:
//! - Pillar 1: 3D DepthField normalization, 3D Depth Relighting & Layered Optical Lens Blur
//! - Pillar 2: Retinexformer Guided Gain Field (full-res sharpness preservation) & NIMA 8-candidate judge
//! - Pillar 3: 512×512 Hair-Level SubjectMatte fusion & foreground occlusion protection
//! - Pillar 4: Zero-Seam Hann-Feathered Tiled DRUNet runner, cancellation & sigma mapping

use std::sync::Arc;

use lumaview_adjust::denoise_fx::{
    DRUNET_TILE_SIZE, compute_drunet_tile_grid, run_drunet_tiled_frame, strength_to_drunet_sigma,
};
use lumaview_adjust::depth_fx::{
    DepthField, SubjectMatte, apply_depth_lens_blur_bgra, apply_depth_relight_linear,
};
use lumaview_adjust::neural_fx::{
    NIMA_BATCH_SIZE, RetinexGainField, apply_retinex_gain_linear, build_nima_candidates,
    decode_nima_scores, select_best_nima_candidate, should_auto_run_retinex,
};
use lumaview_adjust::{
    AdjustmentParams, AutoContext, CancelToken, RenderQuality, apply_adjustments_with_context,
    build_ai_master_presets_with_nima, build_fallback_heuristic_masks,
};
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};

fn make_frame(w: u32, h: u32, fill: impl Fn(u32, u32) -> [u8; 4]) -> DecodedFrame {
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            let bgra = fill(x, y);
            px[o..o + 4].copy_from_slice(&bgra);
        }
    }
    DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(px),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    }
}

#[test]
fn depth_relight_lifts_foreground_and_deepens_background_without_clipping() {
    let w = 64u32;
    let h = 64u32;
    // Left half = far background (depth 0.1), Right half = near subject (depth 0.9)
    let mut raw_depth = vec![0.0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            raw_depth[(y * w + x) as usize] = if x >= w / 2 { 10.0 } else { 1.0 };
        }
    }
    let df = DepthField::build_from_raw(&raw_depth, w, h, None).expect("depth field");
    assert!(df.depth_contrast > 0.3);

    let mut linear = vec![[0.25f32, 0.25, 0.25]; (w * h) as usize];
    apply_depth_relight_linear(&mut linear, w, h, 40.0, 0.85, Some(&df), None, None)
        .expect("relight ok");

    let bg_px = linear[(32 * w + 8) as usize][0];
    let fg_px = linear[(32 * w + 56) as usize][0];
    assert!(fg_px > 0.26, "foreground should brighten, got {fg_px}");
    assert!(bg_px < 0.24, "background should deepen, got {bg_px}");
}

#[test]
fn optical_depth_lens_blur_keeps_foreground_sharp_and_blurs_background() {
    let w = 96u32;
    let h = 96u32;
    // Checkerboard texture on both halves so blur variance is easily measurable!
    let mut frame = make_frame(w, h, |x, y| {
        let v = if ((x / 2) + (y / 2)) % 2 == 0 { 220 } else { 35 };
        [v, v, v, 255]
    });
    let mut raw_depth = vec![0.0f32; (w * h) as usize];
    let mut raw_matte = vec![0.0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let fg = x >= w / 2;
            raw_depth[(y * w + x) as usize] = if fg { 9.0 } else { 1.0 };
            raw_matte[(y * w + x) as usize] = if fg { 1.0 } else { 0.0 };
        }
    }
    let df = DepthField::build_from_raw(&raw_depth, w, h, Some((&raw_matte, w, h))).unwrap();
    let sm = SubjectMatte::build_from_modnet_and_depth(Some((&raw_matte, w, h)), Some(&df), 0.5)
        .unwrap();

    let mut px = frame.bgra_pixels.as_ref().clone();
    apply_depth_lens_blur_bgra(
        &mut px,
        w,
        h,
        85.0,
        -1.0, // auto subject focus!
        &df,
        Some(&sm),
        RenderQuality::Preview,
        None,
    )
    .unwrap();
    frame.bgra_pixels = Arc::new(px);

    let variance = |x_start: u32, x_end: u32| -> f32 {
        let mut vals = Vec::new();
        for y in 16..(h - 16) {
            for x in x_start..x_end {
                vals.push(frame.bgra_pixels[((y * w + x) * 4) as usize] as f32);
            }
        }
        let mean = vals.iter().sum::<f32>() / vals.len() as f32;
        vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / vals.len() as f32
    };
    let bg_var = variance(8, 36);
    let fg_var = variance(60, 88);
    assert!(
        fg_var > bg_var * 3.0,
        "foreground must remain razor-sharp while background blurs: fg_var={fg_var}, bg_var={bg_var}"
    );
}

#[test]
fn retinex_guided_gain_restores_dark_pixels_and_respects_daylight_gate() {
    let dark = make_frame(64, 64, |_, _| [28, 30, 32, 255]);
    let bright = make_frame(64, 64, |_, _| [165, 170, 175, 255]);
    assert!(should_auto_run_retinex(&dark, 0.1, 0.1));
    assert!(!should_auto_run_retinex(&bright, 0.05, 0.1));

    let side = 16usize;
    let plane = side * side;
    let input_nchw = vec![0.15f32; 3 * plane];
    let output_nchw = vec![0.35f32; 3 * plane];
    let field =
        RetinexGainField::build_from_retinex_output(&input_nchw, &output_nchw, 16, 16).unwrap();
    assert!(field.mean_gain > 1.5);

    let mut linear = vec![[0.05f32, 0.05, 0.05]; 32 * 32];
    apply_retinex_gain_linear(&mut linear, 32, 32, 80.0, &field);
    assert!(linear[512][0] > 0.08, "dark linear pixel must brighten");
}

#[test]
fn retinex_gain_field_rejects_nan_and_fp16_overflow_corrupted_tensors() {
    let input = vec![0.40f32; 3 * 16 * 16];
    let nan_out = vec![f32::NAN; 3 * 16 * 16];
    assert!(
        RetinexGainField::build_from_retinex_output(&input, &nan_out, 16, 16).is_none(),
        "NaN Retinexformer output must be rejected instead of blacking out image"
    );

    let overflow_out = vec![-18.5f32; 3 * 16 * 16];
    assert!(
        RetinexGainField::build_from_retinex_output(&input, &overflow_out, 16, 16).is_none(),
        "FP16-overflowed negative Retinexformer output must be rejected"
    );
}

#[test]
fn nima_8_candidate_judge_selects_higher_scoring_safe_candidate() {
    let base = AdjustmentParams::default();
    let cands = build_nima_candidates(&base, false, true, true);
    assert_eq!(cands.len(), NIMA_BATCH_SIZE);

    // Mock NIMA output where candidate 6 (depth relight) scores strongly at bin 8 (~8.0/10)
    let mut raw = vec![0.0f32; NIMA_BATCH_SIZE * 10];
    for i in 0..NIMA_BATCH_SIZE {
        raw[i * 10 + 4] = 1.0; // score 5.0
    }
    raw[6 * 10 + 4] = 0.0;
    raw[6 * 10 + 7] = 1.0; // score 8.0!

    let scores = decode_nima_scores(&raw, NIMA_BATCH_SIZE);
    assert!((scores[0] - 5.0).abs() < 0.01);
    assert!((scores[6] - 8.0).abs() < 0.01);

    let penalties = vec![0.0f32; NIMA_BATCH_SIZE];
    let (winner, sc, gain) = select_best_nima_candidate(cands, &scores, &penalties);
    assert!(winner.depth_relight > 10.0);
    assert!((sc - 8.0).abs() < 0.01);
    assert!(gain > 2.5);

    // Also test full end-to-end `build_ai_master_presets_with_nima`
    let photo = make_frame(128, 128, |x, y| {
        [(x * 2) as u8, (y * 2) as u8, 140, 255]
    });
    let masks = build_fallback_heuristic_masks(&photo);
    let presets = build_ai_master_presets_with_nima(
        &photo,
        Some(&masks),
        &AutoContext::default(),
        |_tensor| Some(raw.clone()),
    );
    assert_eq!(presets.len(), 3);
    assert!(presets.iter().all(|p| p.nima_score.is_some()));
}

#[test]
fn drunet_tiled_runner_has_zero_seam_and_supports_cancellation() {
    assert_eq!(strength_to_drunet_sigma(0.0), 0.0);
    assert!(strength_to_drunet_sigma(50.0) > 15.0);
    assert!(strength_to_drunet_sigma(100.0) > 45.0);

    // 700×600 requires 2×2 = 4 overlapping 512×512 tiles!
    let grid = compute_drunet_tile_grid(700, 600);
    assert_eq!(grid.len(), 4);

    let frame = make_frame(700, 600, |x, y| {
        let r = ((x * 255) / 699) as u8;
        let g = ((y * 255) / 599) as u8;
        [120, g, r, 231]
    });

    // Identity denoiser mock: copies input RGB [0..3*PLANE] straight to output!
    let mut progress_steps = Vec::new();
    let plane = DRUNET_TILE_SIZE * DRUNET_TILE_SIZE;
    let out = run_drunet_tiled_frame(
        &frame,
        50.0,
        None,
        |tile_in| {
            assert_eq!(tile_in.len(), 4 * plane);
            assert!(tile_in[3 * plane] > 0.05);
            Ok(tile_in[..3 * plane].to_vec())
        },
        |done, total| progress_steps.push((done, total)),
    )
    .expect("tiled denoise ok");

    assert_eq!(progress_steps.last().copied(), Some((4, 4)));
    assert_eq!(out.width, frame.width);
    assert_eq!(out.height, frame.height);
    // Max pixel diff across entire 700×600 image including all overlap seams must be <= 1 LSB!
    let mut max_diff = 0i32;
    for (a, b) in frame.bgra_pixels.iter().zip(out.bgra_pixels.iter()) {
        max_diff = max_diff.max((*a as i32 - *b as i32).abs());
    }
    assert!(max_diff <= 1, "expected zero tile seam (<=1 LSB), got max_diff={max_diff}");

    // Verify cooperative cancellation aborts immediately
    let token = CancelToken::new();
    token.cancel();
    let cancelled = run_drunet_tiled_frame(
        &frame,
        50.0,
        Some(&token),
        |_| unreachable!("cancelled before first tile"),
        |_, _| {},
    );
    assert!(cancelled.is_err());
}

#[test]
fn ai_spatial_params_fingerprint_and_backward_compat_work() {
    let mut p = AdjustmentParams::default();
    assert!(p.is_identity());
    p.ai_denoise = 35.0;
    assert!(!p.is_identity());
    assert!(!p.fingerprint().is_identity());

    // Pure ai_denoise frame short-circuits cleanly inside apply_adjustments_with_context
    let frame = make_frame(32, 32, |_, _| [100, 120, 140, 255]);
    let out = apply_adjustments_with_context(&frame, &p, RenderQuality::Preview, None, None)
        .expect("pure ai_denoise short-circuit");
    assert_eq!(out.bgra_pixels, frame.bgra_pixels);
}

#[test]
fn dual_natural_retouch_supports_both_standalone_and_preserving_active_filter() {
    let dark_photo = make_frame(96, 96, |x, y| {
        let b = (30 + (x * 40 / 96)) as u8;
        let g = (38 + (y * 45 / 96)) as u8;
        let r = (45 + (x * 50 / 96)) as u8;
        [b, g, r, 255]
    });
    let masks = build_fallback_heuristic_masks(&dark_photo);

    // Path 1: Standalone filter-free natural retouch
    let standalone = lumaview_adjust::build_ai_natural_retouch_params(
        &dark_photo,
        Some(&masks),
        &AutoContext::default(),
    );
    assert!(standalone.params.film_id.is_empty());
    assert!(!standalone.params.is_identity());

    // Path 2: Filter ALREADY applied with custom strength/grain/bokeh/denoise -> stack natural retouch!
    let custom_film = AdjustmentParams {
        film_id: "fuji-classic-chrome".to_string(),
        enabled_film: true,
        film_strength: 0.65,
        film_grain: 28.0,
        film_halation: 18.0,
        depth_blur: 40.0,
        ai_denoise: 35.0,
        ..Default::default()
    };
    let stacked = lumaview_adjust::build_ai_natural_retouch_preserving_film(
        &dark_photo,
        &custom_film,
        Some(&masks),
        &AutoContext::default(),
    );
    // Exact user filter & spatial settings MUST be preserved 100%!
    assert_eq!(stacked.params.film_id, "fuji-classic-chrome");
    assert!(stacked.params.enabled_film);
    assert!((stacked.params.film_strength - 0.65).abs() < 1e-4);
    assert!((stacked.params.film_grain - 28.0).abs() < 1e-4);
    assert!((stacked.params.film_halation - 18.0).abs() < 1e-4);
    assert!((stacked.params.depth_blur - 40.0).abs() < 1e-4);
    assert!((stacked.params.ai_denoise - 35.0).abs() < 1e-4);
    // AND natural retouch parameters were genuinely added on top!
    assert!(
        stacked.params.exposure.abs() > 0.01
            || !stacked.params.tone_curve.is_identity()
            || stacked.params.shadows.abs() > 0.5,
        "natural retouch should add tone/curve refinements on top of active filter"
    );
    // Roundtrip serialization preserves BOTH filter and natural retouch cleanly!
    let json = serde_json::to_string(&stacked.params).unwrap();
    let rt: AdjustmentParams = serde_json::from_str(&json).unwrap();
    assert_eq!(rt, stacked.params);
}
