//! Strong classical (non-neural) ensemble auto white balance and scene-aware
//! joint tone / contrast / dehaze / HDR fusion estimator.
//!
//! White balance ensemble combines 4 physically distinct cues:
//! 1. Shades of Gray (Minkowski p = 6, Finlayson & Trezzi)
//! 2. 1st-Order Grey-Edge (Minkowski p = 4, van de Weijer et al.)
//! 3. Planckian Bright Near-Neutral Estimator (off-locus foliage/paint rejection)
//! 4. Grayness-Index Achromatic Pixel Finder (Qian et al. CVPR 2019)

use lumaview_codec::DecodedFrame;

use crate::color::{illuminant_rgb_to_wb_sliders, luma_rec709, srgb_u8_to_linear};
use crate::dehaze::compute_haze_score;
use crate::{AdjustError, AdjustmentParams, AutoContext, AutoReport, SceneClass, WbEstimate};

struct AnalysisGrid {
    w: usize,
    h: usize,
    lin_r: Vec<f32>,
    lin_g: Vec<f32>,
    lin_b: Vec<f32>,
    lin_y: Vec<f32>,
    srgb_y: Vec<f32>,
    sat: Vec<f32>,
    max_srgb: Vec<f32>,
}

fn build_analysis_grid(frame: &DecodedFrame) -> Result<AnalysisGrid, AdjustError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(AdjustError::InvalidFrame("图像尺寸不能为 0"));
    }
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(AdjustError::InvalidFrame("图像尺寸溢出"))?;
    if frame.bgra_pixels.len() != expected {
        return Err(AdjustError::InvalidFrame("BGRA 像素缓冲区长度与尺寸不匹配"));
    }

    let w = frame.width as usize;
    let h = frame.height as usize;
    let step = (w.max(h) / 256).max(1);
    let sw = w.div_ceil(step);
    let sh = h.div_ceil(step);
    let n = sw * sh;

    let mut lin_r = Vec::with_capacity(n);
    let mut lin_g = Vec::with_capacity(n);
    let mut lin_b = Vec::with_capacity(n);
    let mut lin_y = Vec::with_capacity(n);
    let mut srgb_y = Vec::with_capacity(n);
    let mut sat = Vec::with_capacity(n);
    let mut max_srgb = Vec::with_capacity(n);

    for sy in 0..sh {
        let y = (sy * step).min(h - 1);
        for sx in 0..sw {
            let x = (sx * step).min(w - 1);
            let idx = (y * w + x) * 4;
            let b_u8 = frame.bgra_pixels[idx];
            let g_u8 = frame.bgra_pixels[idx + 1];
            let r_u8 = frame.bgra_pixels[idx + 2];

            let lr = srgb_u8_to_linear(r_u8);
            let lg = srgb_u8_to_linear(g_u8);
            let lb = srgb_u8_to_linear(b_u8);
            let ly = luma_rec709(lr, lg, lb);

            let sr = r_u8 as f32 * (1.0 / 255.0);
            let sg = g_u8 as f32 * (1.0 / 255.0);
            let sb = b_u8 as f32 * (1.0 / 255.0);
            let mx = sr.max(sg).max(sb);
            let mn = sr.min(sg).min(sb);
            let s = if mx > 1e-5 { (mx - mn) / mx } else { 0.0 };

            lin_r.push(lr);
            lin_g.push(lg);
            lin_b.push(lb);
            lin_y.push(ly);
            srgb_y.push(luma_rec709(sr, sg, sb));
            sat.push(s);
            max_srgb.push(mx);
        }
    }

    Ok(AnalysisGrid {
        w: sw,
        h: sh,
        lin_r,
        lin_g,
        lin_b,
        lin_y,
        srgb_y,
        sat,
        max_srgb,
    })
}

fn normalize_illuminant(rgb: [f32; 3]) -> Option<[f32; 3]> {
    let r = rgb[0].max(0.0);
    let g = rgb[1].max(0.0);
    let b = rgb[2].max(0.0);
    let y = luma_rec709(r, g, b);
    if !y.is_finite() || y < 1e-5 {
        return None;
    }
    let nr = (r / y).clamp(0.25, 3.0);
    let ng = (g / y).clamp(0.25, 3.0);
    let nb = (b / y).clamp(0.25, 3.0);
    let y2 = luma_rec709(nr, ng, nb).max(1e-5);
    Some([nr / y2, ng / y2, nb / y2])
}

/// Checks how close an RGB illuminant estimate lies to the physically plausible
/// daylight/tungsten Planckian locus (rejects pure green foliage or neon paint).
fn planckian_plausibility(rgb: [f32; 3]) -> f32 {
    let g = rgb[1].max(1e-4);
    let u = (rgb[0].max(1e-4) / g).ln(); // ln(R/G)
    let v = (rgb[2].max(1e-4) / g).ln(); // ln(B/G)
    // Along natural blackbody/daylight illuminants, u + 0.88*v stays near 0 (small Duv),
    // while green foliage has both u << 0 and v << 0 (so u + 0.88*v << 0).
    let duv_proxy = (0.52 * u + 0.48 * v).abs();
    let temp_span = (u - v).abs();
    if temp_span > 2.2 {
        return 0.05;
    }
    (-(duv_proxy / 0.28).powi(2)).exp()
}

fn compute_chroma_diversity(grid: &AnalysisGrid) -> f32 {
    let mut bins = [0u32; 12];
    let mut total = 0u32;
    for i in 0..grid.lin_r.len() {
        if grid.lin_y[i] < 0.01 || grid.max_srgb[i] > 0.96 || grid.sat[i] < 0.14 {
            continue;
        }
        let r = grid.lin_r[i];
        let g = grid.lin_g[i];
        let b = grid.lin_b[i];
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let delta = mx - mn;
        if delta < 1e-5 {
            continue;
        }
        let hue = if (mx - r).abs() < 1e-6 {
            60.0 * (((g - b) / delta).rem_euclid(6.0))
        } else if (mx - g).abs() < 1e-6 {
            60.0 * (((b - r) / delta) + 2.0)
        } else {
            60.0 * (((r - g) / delta) + 4.0)
        }
        .rem_euclid(360.0);
        let bin = ((hue / 30.0) as usize).min(11);
        bins[bin] += 1;
        total += 1;
    }
    if total < 24 {
        return 0.15;
    }
    let inv = 1.0 / total as f32;
    let mut entropy = 0.0f32;
    for &c in &bins {
        if c > 0 {
            let p = c as f32 * inv;
            entropy -= p * p.ln();
        }
    }
    (entropy / 12.0f32.ln()).clamp(0.0, 1.0)
}

/// Cue 1: Shades of Gray (Minkowski p = 6)
fn cue_shades_of_gray(grid: &AnalysisGrid, diversity: f32) -> Option<([f32; 3], f32)> {
    let mut sum = [0.0f64; 3];
    let mut cnt = 0u64;
    for i in 0..grid.lin_r.len() {
        if grid.lin_y[i] < 0.008 || grid.max_srgb[i] > 0.96 {
            continue;
        }
        sum[0] += (grid.lin_r[i] as f64).powi(6);
        sum[1] += (grid.lin_g[i] as f64).powi(6);
        sum[2] += (grid.lin_b[i] as f64).powi(6);
        cnt += 1;
    }
    if cnt < 16 {
        return None;
    }
    let inv = 1.0 / cnt as f64;
    let est = normalize_illuminant([
        (sum[0] * inv).powf(1.0 / 6.0) as f32,
        (sum[1] * inv).powf(1.0 / 6.0) as f32,
        (sum[2] * inv).powf(1.0 / 6.0) as f32,
    ])?;
    let plaus = planckian_plausibility(est);
    // Strongly downweight on monochromatic scenes so green grass doesn't dominate
    let weight = (0.12 + 0.88 * diversity * diversity) * (0.20 + 0.80 * plaus);
    Some((est, weight))
}

/// Cue 2: 1st-Order Grey-Edge (Minkowski p = 4 on smoothed linear RGB gradients)
fn cue_grey_edge(grid: &AnalysisGrid) -> Option<([f32; 3], f32)> {
    let w = grid.w;
    let h = grid.h;
    if w < 5 || h < 5 {
        return None;
    }
    // Lightweight 3x3 binomial smoothing to reject pixel-level noise before gradients
    let smooth = |plane: &[f32]| -> Vec<f32> {
        let mut out = vec![0.0f32; w * h];
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let c = y * w + x;
                out[c] = (plane[c - w - 1]
                    + 2.0 * plane[c - w]
                    + plane[c - w + 1]
                    + 2.0 * plane[c - 1]
                    + 4.0 * plane[c]
                    + 2.0 * plane[c + 1]
                    + plane[c + w - 1]
                    + 2.0 * plane[c + w]
                    + plane[c + w + 1])
                    * (1.0 / 16.0);
            }
        }
        out
    };

    let sr = smooth(&grid.lin_r);
    let sg = smooth(&grid.lin_g);
    let sb = smooth(&grid.lin_b);

    let mut sum = [0.0f64; 3];
    let mut cnt = 0u64;
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let c = y * w + x;
            if grid.max_srgb[c] > 0.95
                || grid.max_srgb[c - 1] > 0.95
                || grid.max_srgb[c + 1] > 0.95
                || grid.max_srgb[c - w] > 0.95
                || grid.max_srgb[c + w] > 0.95
            {
                continue;
            }
            let dr = ((sr[c + 1] - sr[c - 1]).hypot(sr[c + w] - sr[c - w])) as f64;
            let dg = ((sg[c + 1] - sg[c - 1]).hypot(sg[c + w] - sg[c - w])) as f64;
            let db = ((sb[c + 1] - sb[c - 1]).hypot(sb[c + w] - sb[c - w])) as f64;
            if dr + dg + db < 0.015 {
                continue;
            }
            sum[0] += dr.powi(4);
            sum[1] += dg.powi(4);
            sum[2] += db.powi(4);
            cnt += 1;
        }
    }
    if cnt < 20 {
        return None;
    }
    let inv = 1.0 / cnt as f64;
    let est = normalize_illuminant([
        (sum[0] * inv).powf(0.25) as f32,
        (sum[1] * inv).powf(0.25) as f32,
        (sum[2] * inv).powf(0.25) as f32,
    ])?;
    let plaus = planckian_plausibility(est);
    let edge_density = (cnt as f32 / ((w * h) as f32 * 0.05)).clamp(0.25, 1.0);
    Some((est, 1.05 * edge_density * (0.25 + 0.75 * plaus)))
}

/// Cue 3: Planckian Bright Near-Neutral Estimator (rejects off-locus saturated surfaces)
fn cue_planckian_bright(grid: &AnalysisGrid) -> Option<([f32; 3], f32)> {
    let mut cands: Vec<(f32, [f32; 3], f32)> = Vec::new();
    for i in 0..grid.lin_r.len() {
        let y = grid.lin_y[i];
        if y < 0.12 || grid.max_srgb[i] > 0.94 {
            continue;
        }
        let rgb = [grid.lin_r[i], grid.lin_g[i], grid.lin_b[i]];
        let plaus = planckian_plausibility(rgb);
        if plaus > 0.45 {
            cands.push((y, rgb, plaus));
        }
    }
    if cands.len() < 12 {
        return None;
    }
    cands.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let top_n = (cands.len() / 5).clamp(8, 256).min(cands.len());
    let mut rs = Vec::with_capacity(top_n);
    let mut gs = Vec::with_capacity(top_n);
    let mut bs = Vec::with_capacity(top_n);
    for &(_, rgb, _) in &cands[..top_n] {
        let y = luma_rec709(rgb[0], rgb[1], rgb[2]).max(1e-4);
        rs.push(rgb[0] / y);
        gs.push(rgb[1] / y);
        bs.push(rgb[2] / y);
    }
    rs.sort_unstable_by(f32::total_cmp);
    gs.sort_unstable_by(f32::total_cmp);
    bs.sort_unstable_by(f32::total_cmp);
    let mid = top_n / 2;
    let est = normalize_illuminant([rs[mid], gs[mid], bs[mid]])?;
    let coverage = (cands.len() as f32 / (grid.lin_r.len() as f32 * 0.08)).clamp(0.25, 1.0);
    Some((est, 0.85 * coverage * planckian_plausibility(est)))
}

/// Cue 4: Grayness-Index Achromatic Pixel Finder (Qian et al. CVPR 2019).
/// Identifies pixels whose local log-RGB spatial contrast is equal across R, G, B
/// (an illumination-invariant signature of true gray/achromatic surfaces).
fn cue_grayness_index(grid: &AnalysisGrid) -> Option<([f32; 3], f32)> {
    let w = grid.w;
    let h = grid.h;
    if w < 5 || h < 5 {
        return None;
    }
    let n = w * h;
    let mut log_r = vec![0.0f32; n];
    let mut log_g = vec![0.0f32; n];
    let mut log_b = vec![0.0f32; n];
    for i in 0..n {
        log_r[i] = (grid.lin_r[i] + 1e-4).ln();
        log_g[i] = (grid.lin_g[i] + 1e-4).ln();
        log_b[i] = (grid.lin_b[i] + 1e-4).ln();
    }

    let mut scored: Vec<(f32, [f32; 3])> = Vec::new();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let c = y * w + x;
            if grid.lin_y[c] < 0.025 || grid.max_srgb[c] > 0.94 {
                continue;
            }
            // 3x3 local mean of log RGB
            let mean3 = |buf: &[f32]| -> f32 {
                (buf[c - w - 1]
                    + buf[c - w]
                    + buf[c - w + 1]
                    + buf[c - 1]
                    + buf[c]
                    + buf[c + 1]
                    + buf[c + w - 1]
                    + buf[c + w]
                    + buf[c + w + 1])
                    * (1.0 / 9.0)
            };
            let dr = log_r[c] - mean3(&log_r);
            let dg = log_g[c] - mean3(&log_g);
            let db = log_b[c] - mean3(&log_b);
            let mag = dr.abs() + dg.abs() + db.abs();
            // Require genuine local brightness texture so flat colored walls are excluded
            if mag < 0.045 {
                continue;
            }
            let mean_d = (dr + dg + db) * (1.0 / 3.0);
            let std_d = (((dr - mean_d).powi(2) + (dg - mean_d).powi(2) + (db - mean_d).powi(2))
                * (1.0 / 3.0))
                .sqrt();
            let gi_err = std_d / (mag * (1.0 / 3.0) + 0.015);

            let rgb = [grid.lin_r[c], grid.lin_g[c], grid.lin_b[c]];
            if planckian_plausibility(rgb) < 0.30 {
                continue;
            }
            scored.push((gi_err, rgb));
        }
    }

    if scored.len() < 16 {
        return None;
    }
    scored.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let pick = (scored.len() / 15).clamp(8, 160).min(scored.len());
    let mut rs = Vec::with_capacity(pick);
    let mut gs = Vec::with_capacity(pick);
    let mut bs = Vec::with_capacity(pick);
    let mut avg_err = 0.0f32;
    for &(err, rgb) in &scored[..pick] {
        let y = luma_rec709(rgb[0], rgb[1], rgb[2]).max(1e-4);
        rs.push(rgb[0] / y);
        gs.push(rgb[1] / y);
        bs.push(rgb[2] / y);
        avg_err += err;
    }
    avg_err /= pick as f32;
    rs.sort_unstable_by(f32::total_cmp);
    gs.sort_unstable_by(f32::total_cmp);
    bs.sort_unstable_by(f32::total_cmp);
    let mid = pick / 2;
    let est = normalize_illuminant([rs[mid], gs[mid], bs[mid]])?;
    let quality_w = (1.0 - (avg_err / 0.45).clamp(0.0, 0.85)) * planckian_plausibility(est);
    Some((est, 1.30 * quality_w.max(0.20)))
}

fn estimate_wb_from_grid(grid: &AnalysisGrid, ctx: &AutoContext) -> WbEstimate {
    let diversity = compute_chroma_diversity(grid);

    let mut cues: Vec<([f32; 3], f32)> = Vec::with_capacity(4);
    if let Some(c) = cue_shades_of_gray(grid, diversity) {
        cues.push(c);
    }
    if let Some(c) = cue_grey_edge(grid) {
        cues.push(c);
    }
    if let Some(c) = cue_planckian_bright(grid) {
        cues.push(c);
    }
    if let Some(c) = cue_grayness_index(grid) {
        cues.push(c);
    }

    if cues.is_empty() {
        return WbEstimate {
            temperature: 0.0,
            tint: 0.0,
            confidence: 0.0,
            illuminant_rgb: [1.0, 1.0, 1.0],
        };
    }

    // Fuse in log-chromaticity space (ln(R/G), ln(B/G)) with IRLS Huber outlier rejection
    let log_cues: Vec<(f32, f32, f32)> = cues
        .iter()
        .map(|&(rgb, w)| {
            let g = rgb[1].max(1e-4);
            ((rgb[0].max(1e-4) / g).ln(), (rgb[2].max(1e-4) / g).ln(), w.max(0.01))
        })
        .collect();

    let mut w_sum = 0.0f32;
    let mut u_acc = 0.0f32;
    let mut v_acc = 0.0f32;
    for &(u, v, w) in &log_cues {
        u_acc += u * w;
        v_acc += v * w;
        w_sum += w;
    }
    let mut u_est = u_acc / w_sum;
    let mut v_est = v_acc / w_sum;

    // 2 iterations of Huber reweighting so a single tricked cue cannot pull the consensus
    for _ in 0..2 {
        let mut rw_sum = 0.0f32;
        let mut ru = 0.0f32;
        let mut rv = 0.0f32;
        for &(u, v, w) in &log_cues {
            let dist = (u - u_est).hypot(v - v_est);
            let huber = if dist <= 0.14 { 1.0 } else { 0.14 / dist };
            let eff_w = w * huber;
            ru += u * eff_w;
            rv += v * eff_w;
            rw_sum += eff_w;
        }
        if rw_sum > 1e-5 {
            u_est = ru / rw_sum;
            v_est = rv / rw_sum;
        }
    }

    // Measure inter-cue dispersion for confidence score
    let mut disp_acc = 0.0f32;
    let mut dw_sum = 0.0f32;
    for &(u, v, w) in &log_cues {
        disp_acc += (u - u_est).hypot(v - v_est) * w;
        dw_sum += w;
    }
    let mean_disp = if dw_sum > 1e-5 { disp_acc / dw_sum } else { 0.5 };
    let agreement = (1.0 - (mean_disp / 0.55).clamp(0.0, 0.80)).clamp(0.20, 1.0);
    let cue_factor = (cues.len() as f32 / 3.0).clamp(0.45, 1.0);
    let mut confidence = (agreement * cue_factor * (0.45 + 0.55 * diversity)).clamp(0.15, 0.98);

    let est_rgb = normalize_illuminant([u_est.exp(), 1.0, v_est.exp()]).unwrap_or([1.0, 1.0, 1.0]);
    let (mut temp, mut tint) = illuminant_rgb_to_wb_sliders(est_rgb);

    // Apply tasteful damping based on context & confidence
    let mut strength = 0.60 + 0.35 * confidence;
    if ctx.is_raw_source {
        strength *= 0.80;
    }
    if ctx.preserve_mood && diversity < 0.32 && temp < -25.0 {
        // Low-diversity warm scene (e.g., sunset/golden hour): soften neutralization
        strength *= 0.72;
        confidence *= 0.85;
    }

    temp = (temp * strength).clamp(-85.0, 85.0);
    tint = (tint * strength).clamp(-65.0, 65.0);

    // Deadband prevents noisy micro-tweaks on already neutral photos
    if temp.abs() < 2.5 {
        temp = 0.0;
    }
    if tint.abs() < 2.5 {
        tint = 0.0;
    }

    WbEstimate {
        temperature: (temp * 10.0).round() / 10.0,
        tint: (tint * 10.0).round() / 10.0,
        confidence,
        illuminant_rgb: est_rgb,
    }
}

pub fn estimate_auto_wb(
    frame: &DecodedFrame,
    ctx: &AutoContext,
) -> Result<WbEstimate, AdjustError> {
    let grid = build_analysis_grid(frame)?;
    Ok(estimate_wb_from_grid(&grid, ctx))
}

pub fn estimate_haze_score(frame: &DecodedFrame) -> Result<f32, AdjustError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(AdjustError::InvalidFrame("图像尺寸不能为 0"));
    }
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(AdjustError::InvalidFrame("图像尺寸溢出"))?;
    if frame.bgra_pixels.len() != expected {
        return Err(AdjustError::InvalidFrame("BGRA 像素缓冲区长度与尺寸不匹配"));
    }
    Ok(compute_haze_score(
        &frame.bgra_pixels,
        frame.width,
        frame.height,
    ))
}

pub fn auto_adjust(frame: &DecodedFrame, ctx: &AutoContext) -> Result<AutoReport, AdjustError> {
    let grid = build_analysis_grid(frame)?;
    let wb = estimate_wb_from_grid(&grid, ctx);
    let haze_score = compute_haze_score(&frame.bgra_pixels, frame.width, frame.height);

    let n = grid.lin_y.len();
    let w = grid.w;
    let h = grid.h;

    let mut sorted_srgb_y = grid.srgb_y.clone();
    let mut sorted_lin_y = grid.lin_y.clone();
    let mut sorted_max = grid.max_srgb.clone();
    let mut sorted_sat = grid.sat.clone();
    sorted_srgb_y.sort_unstable_by(f32::total_cmp);
    sorted_lin_y.sort_unstable_by(f32::total_cmp);
    sorted_max.sort_unstable_by(f32::total_cmp);
    sorted_sat.sort_unstable_by(f32::total_cmp);

    let pct = |arr: &[f32], num: usize, den: usize| -> f32 {
        arr[((arr.len() - 1) * num / den).min(arr.len() - 1)]
    };

    let p05_s = pct(&sorted_srgb_y, 5, 100);
    let p50_s = pct(&sorted_srgb_y, 50, 100);
    let p95_s = pct(&sorted_srgb_y, 95, 100);

    let p01_l = pct(&sorted_lin_y, 1, 100);
    let p99_l = pct(&sorted_lin_y, 99, 100);
    let p98_max_lin = crate::color::srgb_to_linear_f32(pct(&sorted_max, 98, 100));
    let med_sat = pct(&sorted_sat, 50, 100);

    let dynamic_range_stops = ((p99_l + 1e-4) / (p01_l + 1e-4)).log2().clamp(0.0, 14.0);

    // Compute global log-average key, center-weighted key, perimeter key, and tonal masses
    let mut log_sum = 0.0f64;
    let mut c_log_sum = 0.0f64;
    let mut c_w_sum = 0.0f64;
    let mut o_lin_sum = 0.0f64;
    let mut o_cnt = 0u64;
    let mut c_lin_sum = 0.0f64;
    let mut c_cnt = 0u64;

    let mut deep_dark_cnt = 0u64;
    let mut shadow_cnt = 0u64;
    let mut highlight_cnt = 0u64;

    for y in 0..h {
        let ny = (y as f32 + 0.5) / h as f32 - 0.5;
        for x in 0..w {
            let nx = (x as f32 + 0.5) / w as f32 - 0.5;
            let idx = y * w + x;
            let ly = grid.lin_y[idx];
            let sy = grid.srgb_y[idx];
            let ln_y = (ly + 0.002).ln() as f64;
            log_sum += ln_y;

            let r2 = nx * nx + ny * ny;
            let cw = (-(r2 / 0.10)).exp() as f64;
            c_log_sum += ln_y * cw;
            c_w_sum += cw;

            if nx.abs() < 0.24 && ny.abs() < 0.26 {
                c_lin_sum += ly as f64;
                c_cnt += 1;
            } else if nx.abs() > 0.34 || ny.abs() > 0.34 {
                o_lin_sum += ly as f64;
                o_cnt += 1;
            }

            if sy < 0.10 {
                deep_dark_cnt += 1;
            }
            if sy < 0.24 {
                shadow_cnt += 1;
            }
            if sy > 0.80 {
                highlight_cnt += 1;
            }
        }
    }

    let inv_n = 1.0 / n.max(1) as f32;
    let key_global = (log_sum / n.max(1) as f64).exp() as f32;
    let key_center = (c_log_sum / c_w_sum.max(1e-6)).exp() as f32;
    let mean_center = (c_lin_sum / c_cnt.max(1) as f64) as f32;
    let mean_outer = (o_lin_sum / o_cnt.max(1) as f64) as f32;

    let deep_dark_mass = deep_dark_cnt as f32 * inv_n;
    let shadow_mass = shadow_cnt as f32 * inv_n;
    let highlight_mass = highlight_cnt as f32 * inv_n;
    let spread = (p95_s - p05_s).max(0.0);

    // 1. Classify scene
    let is_backlit = (mean_outer > mean_center * 3.0 && mean_outer > 0.45 && mean_center < 0.14)
        || (shadow_mass > 0.22 && highlight_mass > 0.24 && dynamic_range_stops > 5.0);

    let scene_class = if is_backlit {
        SceneClass::BacklitHighDr
    } else if haze_score > 0.35 && spread < 0.65 {
        SceneClass::HazyLowContrast
    } else if p50_s < 0.16 && deep_dark_mass > 0.60 && highlight_mass < 0.12 {
        SceneClass::LowKey
    } else if p50_s > 0.72 && highlight_mass > 0.45 && shadow_mass < 0.08 {
        SceneClass::HighKey
    } else {
        SceneClass::Normal
    };

    // 2. Solve constrained Exposure, Highlights, Shadows, Whites, Blacks, Dehaze, Contrast, Clarity, Vibrance
    let metered_key = if ctx.center_weighted {
        (0.55 * key_center + 0.45 * key_global).max(0.004)
    } else {
        key_global.max(0.004)
    };

    let mut params = AdjustmentParams {
        temperature: wb.temperature,
        tint: wb.tint,
        ..Default::default()
    };

    let mut exposure = match scene_class {
        SceneClass::LowKey => {
            if ctx.preserve_mood {
                // Keep night/low-key mood intact: gentle visibility lift only
                let target = (metered_key * 1.40).min(0.045);
                (target / metered_key).log2().clamp(-0.20, 0.55)
            } else {
                (0.10 / metered_key).log2().clamp(0.0, 1.4)
            }
        }
        SceneClass::HighKey => (0.34 / metered_key).log2().clamp(-0.75, 0.35),
        SceneClass::BacklitHighDr => {
            // Avoid blowing out the bright backdrop; rely on shadows/highlights/fusion
            (0.16 / key_global.max(0.01)).log2().clamp(-0.35, 0.45)
        }
        SceneClass::HazyLowContrast => {
            // Dehaze removes bright veil; keep exposure neutral or slightly trimmed
            (0.20 / key_global.max(0.01)).log2().clamp(-0.30, 0.30)
        }
        SceneClass::Normal => (0.18 / metered_key).log2().clamp(-1.15, 1.05),
    };

    // Strict RGB highlight-clipping guard on positive exposure: lift shadows instead of blowing sky!
    let mut deferred_shadow_lift = 0.0f32;
    if exposure > 0.0 && p98_max_lin > 0.12 {
        let max_safe_gain = 0.94 / p98_max_lin.max(0.05);
        let max_safe_ev = max_safe_gain.log2().max(0.0);
        let headroom = if highlight_mass < 0.04 { 0.18 } else { 0.0 };
        let capped = exposure.min(max_safe_ev + headroom);
        if capped < exposure - 0.10 {
            // Transfer trimmed exposure headroom into edge-preserving shadow lift + highlight hold
            deferred_shadow_lift = ((exposure - capped) * 34.0).clamp(0.0, 32.0);
        }
        exposure = capped;
    }

    // Smooth damping so already well-exposed photos aren't jittered
    if exposure.abs() < 0.10 {
        exposure = 0.0;
    }
    params.exposure = (exposure * 20.0).round() / 20.0;

    // Predict post-exposure shadow & highlight behavior
    let exp_gain = 2.0_f32.powf(params.exposure);
    let post_p01_s = crate::color::linear_to_srgb_f32(p01_l * exp_gain);
    let post_p99_s = crate::color::linear_to_srgb_f32((p99_l * exp_gain).min(1.0));

    match scene_class {
        SceneClass::BacklitHighDr => {
            let ratio_strength = ((mean_outer / mean_center.max(0.01)).log2() / 5.5).clamp(0.45, 1.0);
            params.shadows = (36.0 + 30.0 * ratio_strength).clamp(25.0, 72.0);
            params.highlights = -(28.0 + 28.0 * ratio_strength).clamp(20.0, 62.0);
            params.contrast = 10.0;
            params.clarity = 12.0;
            if ctx.enable_local_fusion {
                params.local_tone_fusion = (0.35 + 0.30 * ratio_strength).clamp(0.30, 0.70);
            }
        }
        SceneClass::HazyLowContrast => {
            params.dehaze = ((haze_score - 0.20) * 115.0).clamp(22.0, 68.0);
            params.contrast = ((0.65 - spread) * 35.0).clamp(6.0, 22.0);
            params.clarity = 14.0;
            if highlight_mass > 0.20 {
                params.highlights = -18.0;
            }
        }
        SceneClass::LowKey => {
            // Subtle shadow detail recovery without turning black sky gray
            if deep_dark_mass > 0.75 {
                params.shadows = 14.0;
            }
            if highlight_mass > 0.03 {
                params.highlights = -15.0;
            }
            params.clarity = 8.0;
        }
        SceneClass::HighKey => {
            params.highlights = -24.0;
            if post_p01_s > 0.12 {
                params.blacks = -14.0;
            }
            params.contrast = 10.0;
        }
        SceneClass::Normal => {
            // Highlights & shadows balance
            if highlight_mass > 0.14 || deferred_shadow_lift > 6.0 {
                let hi_pull = ((highlight_mass - 0.10).max(0.0) * 110.0
                    + deferred_shadow_lift * 0.65)
                    .clamp(8.0, 48.0);
                params.highlights = -hi_pull;
            }
            if shadow_mass > 0.22 || deferred_shadow_lift > 4.0 {
                let base_sh = if shadow_mass > 0.22 && params.exposure < 0.65 {
                    (shadow_mass - 0.18) * 90.0
                } else {
                    0.0
                };
                params.shadows = (base_sh + deferred_shadow_lift).clamp(8.0, 56.0);
            }
            // Endpoint stretching (whites / blacks)
            if post_p99_s < 0.88 {
                params.whites = ((0.92 - post_p99_s) * 120.0).clamp(0.0, 35.0);
            }
            if post_p01_s > 0.07 {
                params.blacks = -((post_p01_s - 0.04) * 130.0).clamp(0.0, 32.0);
            }
            // Mild dehaze if atmospheric veil is noticeable even in normal scene
            if haze_score > 0.32 {
                params.dehaze = ((haze_score - 0.26) * 85.0).clamp(0.0, 32.0);
            }
            // Contrast & clarity for flat images
            if spread < 0.62 {
                params.contrast = ((0.68 - spread) * 52.0).clamp(6.0, 26.0);
                params.clarity = ((0.68 - spread) * 32.0).clamp(4.0, 18.0);
            } else if spread < 0.78 {
                params.clarity = 6.0;
            }
        }
    }

    // Intelligent vibrance boost on flat/dull scenes (skin-protected inside LUT)
    if med_sat < 0.28 && scene_class != SceneClass::LowKey {
        params.vibrance = ((0.30 - med_sat) * 85.0).clamp(6.0, 24.0);
    }

    // Round slider outputs cleanly to 0.5 / 0.05 increments for tidy UI presentation
    let round_half = |v: f32| (v * 2.0).round() * 0.5;
    params.contrast = round_half(params.contrast);
    params.highlights = round_half(params.highlights);
    params.shadows = round_half(params.shadows);
    params.whites = round_half(params.whites);
    params.blacks = round_half(params.blacks);
    params.clarity = round_half(params.clarity);
    params.dehaze = round_half(params.dehaze);
    params.vibrance = round_half(params.vibrance);
    params.saturation = round_half(params.saturation);
    params.local_tone_fusion = (params.local_tone_fusion * 20.0).round() / 20.0;

    Ok(AutoReport {
        params: params.clamped(),
        wb_confidence: wb.confidence,
        estimated_illuminant_rgb: wb.illuminant_rgb,
        scene_class,
        haze_score,
        dynamic_range_stops,
    })
}
