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
    DepthField, SubjectMatte, apply_depth_lens_blur_bgra, apply_depth_lens_blur_bgra_with_options,
    apply_depth_relight_linear,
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

#[test]
fn optical_bokeh_eliminates_white_and_dark_halo_on_high_contrast_subject_edges() {
    use lumaview_adjust::apply_depth_lens_blur_bgra_with_options;

    let w = 128u32;
    let h = 128u32;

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

    // Case A: White shirt (248) against dark charcoal background (22) -> ZERO white halo spillover!
    let white_on_dark = make_frame(w, h, |x, _| {
        let v = if x >= w / 2 { 248 } else { 22 };
        [v, v, v, 255]
    });
    for natural_edge in [true, false] {
        let mut px = white_on_dark.bgra_pixels.as_ref().clone();
        apply_depth_lens_blur_bgra_with_options(
            &mut px,
            w,
            h,
            90.0,
            -1.0,
            natural_edge,
            0,
            &df,
            Some(&sm),
            RenderQuality::Preview,
            None,
        )
        .unwrap();

        // Background 4..18px left of the white shirt edge must NOT glow white!
        let mut max_bg_near_edge = 0u8;
        for y in 24..(h - 24) {
            for x in (w / 2 - 18)..(w / 2 - 4) {
                max_bg_near_edge = max_bg_near_edge.max(px[((y * w + x) * 4) as usize]);
            }
        }
        assert!(
            max_bg_near_edge <= 34,
            "white shirt bled halo into dark background (natural_edge={natural_edge}): max_bg={max_bg_near_edge}"
        );

        // White shirt interior stays bright and clean
        let fg_mid = px[((h / 2 * w + (w * 3 / 4)) * 4) as usize];
        assert!(fg_mid >= 242, "foreground white shirt darkened: {fg_mid}");
    }

    // Case B: Black hair (18) against bright sky (238) -> ZERO dark halo spillover!
    let black_on_bright = make_frame(w, h, |x, _| {
        let v = if x >= w / 2 { 18 } else { 238 };
        [v, v, v, 255]
    });
    let mut px_b = black_on_bright.bgra_pixels.as_ref().clone();
    apply_depth_lens_blur_bgra_with_options(
        &mut px_b,
        w,
        h,
        90.0,
        -1.0,
        true,
        0,
        &df,
        Some(&sm),
        RenderQuality::Preview,
        None,
    )
    .unwrap();
    let mut min_bg_near_edge = 255u8;
    for y in 24..(h - 24) {
        for x in (w / 2 - 18)..(w / 2 - 4) {
            min_bg_near_edge = min_bg_near_edge.min(px_b[((y * w + x) * 4) as usize]);
        }
    }
    assert!(
        min_bg_near_edge >= 224,
        "black hair bled dark halo into bright background: min_bg={min_bg_near_edge}"
    );
}

#[test]
fn optical_bokeh_recovers_from_depth_inversion_and_low_confidence_depth() {
    let w = 96u32;
    let h = 96u32;
    let frame = make_frame(w, h, |x, y| {
        let v = if ((x / 2) + (y / 2)) % 2 == 0 { 220 } else { 35 };
        [v, v, v, 255]
    });

    // Inverted depth map: foreground has LOW depth (1.0), background has HIGH depth (9.0),
    // while MODNet hair matte accurately marks the right half as the foreground subject!
    let mut inv_depth = vec![0.0f32; (w * h) as usize];
    let mut raw_matte = vec![0.0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let fg = x >= w / 2;
            inv_depth[(y * w + x) as usize] = if fg { 1.0 } else { 9.0 };
            raw_matte[(y * w + x) as usize] = if fg { 1.0 } else { 0.0 };
        }
    }
    let df = DepthField::build_from_raw(&inv_depth, w, h, Some((&raw_matte, w, h))).unwrap();
    let sm = SubjectMatte::build_from_modnet_and_depth(Some((&raw_matte, w, h)), Some(&df), 0.5)
        .unwrap();

    let mut px = frame.bgra_pixels.as_ref().clone();
    apply_depth_lens_blur_bgra(
        &mut px,
        w,
        h,
        85.0,
        -1.0,
        &df,
        Some(&sm),
        RenderQuality::Preview,
        None,
    )
    .unwrap();

    let variance = |buf: &[u8], x_start: u32, x_end: u32| -> f32 {
        let mut vals = Vec::new();
        for y in 16..(h - 16) {
            for x in x_start..x_end {
                vals.push(buf[((y * w + x) * 4) as usize] as f32);
            }
        }
        let mean = vals.iter().sum::<f32>() / vals.len() as f32;
        vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / vals.len() as f32
    };
    let bg_var = variance(&px, 8, 36);
    let fg_var = variance(&px, 60, 88);
    assert!(
        fg_var > bg_var * 2.5,
        "inverted depth must still protect foreground and blur background: fg_var={fg_var}, bg_var={bg_var}"
    );
}

#[test]
fn drunet_zero_identity_ycbcr_chroma_cleanup_texture_guard_and_nan_safety() {
    use lumaview_adjust::diagnose_frame_noise;

    let w = 128u32;
    let h = 128u32;
    // Left half = flat gray with strong chroma blotch noise; Right half = crisp high-contrast fabric stripes
    let frame = make_frame(w, h, |x, y| {
        if x < w / 2 {
            let hash = ((x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663)) & 0xFF) as i32;
            let cb = (hash - 128) / 3;
            let b = (128 + cb).clamp(0, 255) as u8;
            let r = (128 - cb).clamp(0, 255) as u8;
            [b, 128, r, 217]
        } else {
            let v = if x % 4 < 2 { 210 } else { 70 };
            [v, v, v, 217]
        }
    });

    let diag = diagnose_frame_noise(&frame);
    assert!(diag.chroma_noise > 0.15, "chroma noise should be detected: {diag:?}");

    // 1. Strict 0-strength identity: NEVER invokes model and matches bit-for-bit
    let id_out = run_drunet_tiled_frame(
        &frame,
        0.0,
        None,
        |_| unreachable!("0-strength must not call model"),
        |_, _| {},
    )
    .expect("0-strength identity ok");
    assert_eq!(id_out.bgra_pixels, frame.bgra_pixels);

    // 2. Texture-preserving YCbCr fusion against an aggressively over-smoothing mock model (outputs smooth gray 0.5 + subtle stripe)
    let plane = DRUNET_TILE_SIZE * DRUNET_TILE_SIZE;
    let out = run_drunet_tiled_frame(
        &frame,
        50.0,
        None,
        |tile_in| {
            let mut res = vec![0.5f32; 3 * plane];
            // Simulate a model that wipes chroma noise AND over-smooths right-half stripes to 30% contrast
            for y in 0..DRUNET_TILE_SIZE {
                for x in 0..DRUNET_TILE_SIZE {
                    let i = y * DRUNET_TILE_SIZE + x;
                    let r = tile_in[i];
                    let g = tile_in[plane + i];
                    let b = tile_in[2 * plane + i];
                    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    let smoothed = 0.5 + (luma - 0.5) * 0.45;
                    res[i] = smoothed;
                    res[plane + i] = smoothed;
                    res[2 * plane + i] = smoothed;
                }
            }
            // Inject a NaN pixel to verify FP16 corruption sanitization!
            res[10] = f32::NAN;
            Ok(res)
        },
        |_, _| {},
    )
    .expect("texture-aware denoise ok");

    // Alpha strictly preserved (217)
    assert!(out.bgra_pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 217));

    // Left flat noisy region: chroma spread |R - B| must drop dramatically!
    let chroma_spread = |buf: &[u8]| -> f32 {
        let mut sum = 0.0f32;
        let mut cnt = 0usize;
        for y in 16..(h - 16) {
            for x in 8..(w / 2 - 8) {
                let o = ((y * w + x) * 4) as usize;
                sum += (buf[o + 2] as f32 - buf[o] as f32).abs();
                cnt += 1;
            }
        }
        sum / cnt as f32
    };
    let src_chroma = chroma_spread(&frame.bgra_pixels);
    let out_chroma = chroma_spread(&out.bgra_pixels);
    assert!(
        out_chroma < src_chroma * 0.25,
        "chroma noise must be strongly cleaned: src={src_chroma}, out={out_chroma}"
    );

    // Right textured stripes: texture-aware guard preserves MORE contrast than raw model output (45% of 140 = 63)
    let mut stripe_diff = 0.0f32;
    let mut scnt = 0usize;
    for y in 16..(h - 16) {
        for x in (w / 2 + 8)..(w - 8) {
            let o1 = ((y * w + x) * 4) as usize;
            let o2 = ((y * w + x - 2) * 4) as usize;
            stripe_diff += (out.bgra_pixels[o1 + 1] as f32 - out.bgra_pixels[o2 + 1] as f32).abs();
            scnt += 1;
        }
    }
    let avg_stripe = stripe_diff / scnt as f32;
    assert!(
        avg_stripe > 72.0,
        "texture-aware luma guard must preserve fabric/hair contrast above raw smoothed model (~63): got {avg_stripe}"
    );

    // 3. Tile failure must abort cleanly without returning a half-stitched frame
    let failed = run_drunet_tiled_frame(
        &frame,
        50.0,
        None,
        |_| Err("simulated NPU timeout".to_string()),
        |_, _| {},
    );
    assert!(failed.is_err());
}

#[test]
fn optical_bokeh_cache_isolates_focus_plane_and_edge_mode() {
    let w = 160u32;
    let h = 120u32;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            let checker = (((x / 4) + (y / 4)) % 2) as u8;
            let v = if checker == 0 { 40 } else { 215 };
            bgra[o] = v;
            bgra[o + 1] = v;
            bgra[o + 2] = v;
            bgra[o + 3] = 255;
        }
    }

    // Left third = near foreground (0.90), middle third = midground (0.58), right third = far background (0.12)
    let dw = 64u32;
    let dh = 48u32;
    let mut depth = vec![0.12f32; (dw * dh) as usize];
    for y in 0..dh {
        for x in 0..dw {
            depth[(y * dw + x) as usize] = if x < dw / 3 {
                0.90
            } else if x < (dw * 2) / 3 {
                0.58
            } else {
                0.12
            };
        }
    }
    let dm = DepthField::build_from_raw(&depth, dw, dh, None).expect("depth field");

    let mut focus_fg_1 = bgra.clone();
    let mut focus_fg_2 = bgra.clone();
    let mut focus_bg = bgra.clone();
    let mut focus_fg_strong = bgra.clone();

    apply_depth_lens_blur_bgra_with_options(
        &mut focus_fg_1,
        w,
        h,
        45.0,
        0.90,
        true,
        42,
        &dm,
        None,
        RenderQuality::Preview,
        None,
    )
    .expect("fg1 ok");
    // Repeated call hits BokehMaskCache and must produce byte-identical output
    apply_depth_lens_blur_bgra_with_options(
        &mut focus_fg_2,
        w,
        h,
        45.0,
        0.90,
        true,
        42,
        &dm,
        None,
        RenderQuality::Preview,
        None,
    )
    .expect("fg2 ok");
    assert_eq!(
        focus_fg_1, focus_fg_2,
        "cached bokeh mask reuse must produce deterministic identical pixels"
    );

    // Focusing on background (0.12) must NOT hit the foreground focus cache entry
    apply_depth_lens_blur_bgra_with_options(
        &mut focus_bg,
        w,
        h,
        45.0,
        0.12,
        true,
        42,
        &dm,
        None,
        RenderQuality::Preview,
        None,
    )
    .expect("bg ok");
    // Switching Natural Edge -> Strong Bokeh must isolate cache key too
    apply_depth_lens_blur_bgra_with_options(
        &mut focus_fg_strong,
        w,
        h,
        45.0,
        0.90,
        false,
        42,
        &dm,
        None,
        RenderQuality::Preview,
        None,
    )
    .expect("strong ok");

    let mean_diff = |a: &[u8], b: &[u8]| -> f32 {
        a.iter()
            .zip(b.iter())
            .map(|(&x, &y)| (x as f32 - y as f32).abs())
            .sum::<f32>()
            / a.len() as f32
    };
    let bg_diff = mean_diff(&focus_fg_1, &focus_bg);
    let mode_diff = mean_diff(&focus_fg_1, &focus_fg_strong);
    assert!(
        bg_diff > 8.0,
        "focus plane change must invalidate bokeh mask cache and shift blur plane: diff={bg_diff}"
    );
    assert!(
        mode_diff > 1.5,
        "Natural Edge vs Strong Bokeh mode change must isolate bokeh cache key: diff={mode_diff}"
    );
    const { assert!(lumaview_adjust::BOKEH_MASK_VERSION >= 2) };
}
