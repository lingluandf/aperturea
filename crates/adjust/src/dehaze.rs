//! Photographer-grade Linear-Light Dehaze:
//! Hybrid Dark Channel Prior (DCP) + Color Attenuation Prior (CAP) + Smooth Sky Protection +
//! RawTherapee-inspired `satBlend` (RGB + luminance-only blending) + RapidRAW `HZ_CHROMA_MAX`
//! saturation guard + cached transmission map for silky slider dragging.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use rayon::prelude::*;

use crate::color::{linear_to_srgb_f32, luma_rec709};
use crate::guided::{box_filter_f32, fast_guided_filter};
use crate::{AdjustError, CancelToken, RenderQuality};

fn min_filter_1d_into(src: &[f32], dst: &mut [f32], radius: usize) {
    let n = src.len();
    if n == 0 {
        return;
    }
    if radius == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let mut dq: VecDeque<usize> = VecDeque::with_capacity(radius * 2 + 2);
    let init_end = radius.min(n - 1);
    for i in 0..=init_end {
        while let Some(&back) = dq.back() {
            if src[back] >= src[i] {
                dq.pop_back();
            } else {
                break;
            }
        }
        dq.push_back(i);
    }

    for (i, slot) in dst.iter_mut().enumerate().take(n) {
        let min_allowed = i.saturating_sub(radius);
        while let Some(&front) = dq.front() {
            if front < min_allowed {
                dq.pop_front();
            } else {
                break;
            }
        }
        if i > 0 {
            let add_idx = i + radius;
            if add_idx < n {
                while let Some(&back) = dq.back() {
                    if src[back] >= src[add_idx] {
                        dq.pop_back();
                    } else {
                        break;
                    }
                }
                dq.push_back(add_idx);
            }
        }
        *slot = src[*dq.front().unwrap()];
    }
}

pub fn min_filter_2d(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if w == 0 || h == 0 || radius == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![0.0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let row = &src[y * w..(y + 1) * w];
        min_filter_1d_into(row, out_row, radius);
    });

    let mut dst = vec![0.0f32; w * h];
    let cols: Vec<Vec<f32>> = (0..w)
        .into_par_iter()
        .map(|x| {
            let mut col_in = vec![0.0f32; h];
            for y in 0..h {
                col_in[y] = tmp[y * w + x];
            }
            let mut col_out = vec![0.0f32; h];
            min_filter_1d_into(&col_in, &mut col_out, radius);
            col_out
        })
        .collect();

    dst.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        for x in 0..w {
            out_row[x] = cols[x][y];
        }
    });
    dst
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Estimates an overall haze score in `0.0..=1.0` for auto-adjust & diagnostics.
pub fn compute_haze_score(bgra: &[u8], width: u32, height: u32) -> f32 {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return 0.0;
    }

    let step = (w.max(h) / 192).max(1);
    let sw = w.div_ceil(step);
    let sh = h.div_ceil(step);
    let n = sw * sh;

    let mut min_c = vec![0.0f32; n];
    let mut luma = vec![0.0f32; n];
    let mut cap_depth = vec![0.0f32; n];
    let mut sat_arr = vec![0.0f32; n];

    for sy in 0..sh {
        let y = (sy * step).min(h - 1);
        for sx in 0..sw {
            let x = (sx * step).min(w - 1);
            let idx = (y * w + x) * 4;
            let b = bgra[idx] as f32 * (1.0 / 255.0);
            let g = bgra[idx + 1] as f32 * (1.0 / 255.0);
            let r = bgra[idx + 2] as f32 * (1.0 / 255.0);
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let sat = if mx > 1e-5 { (mx - mn) / mx } else { 0.0 };
            let i = sy * sw + sx;
            min_c[i] = mn;
            luma[i] = luma_rec709(r, g, b);
            sat_arr[i] = sat;
            cap_depth[i] = (mx - sat).clamp(0.0, 1.0);
        }
    }

    let r_patch = (sw.max(sh) / 36).clamp(2, 7);
    let dark = min_filter_2d(&min_c, sw, sh, r_patch);
    let mean_l = box_filter_f32(&luma, sw, sh, r_patch);
    let luma_sq: Vec<f32> = luma.iter().map(|v| v * v).collect();
    let mean_l2 = box_filter_f32(&luma_sq, sw, sh, r_patch);

    let mut non_sky_dark = Vec::with_capacity(n);
    let mut non_sky_cap = Vec::with_capacity(n);
    let mut non_sky_luma = Vec::with_capacity(n);
    for i in 0..n {
        let var = (mean_l2[i] - mean_l[i] * mean_l[i]).max(0.0);
        let is_sky = mean_l[i] > 0.72 && var < 0.0018 && sat_arr[i] < 0.45;
        if !is_sky {
            non_sky_dark.push(dark[i]);
            non_sky_cap.push(cap_depth[i]);
            non_sky_luma.push(luma[i]);
        }
    }

    if non_sky_dark.len() < n / 12 {
        return 0.0;
    }

    non_sky_dark.sort_unstable_by(f32::total_cmp);
    non_sky_cap.sort_unstable_by(f32::total_cmp);
    non_sky_luma.sort_unstable_by(f32::total_cmp);

    let len = non_sky_dark.len();
    let p10_dark = non_sky_dark[len / 10];
    let p50_dark = non_sky_dark[len / 2];
    let p50_cap = non_sky_cap[len / 2];
    let p05_luma = non_sky_luma[len / 20];
    let p95_luma = non_sky_luma[(len * 19) / 20];
    let spread = (p95_luma - p05_luma).max(0.0);

    let veil_floor = smoothstep(0.14, 0.55, p10_dark);
    let veil_median = smoothstep(0.24, 0.65, p50_dark);
    let cap_factor = smoothstep(0.32, 0.78, p50_cap);
    let flat_boost = 0.65 + 0.35 * (1.0 - smoothstep(0.35, 0.80, spread));

    ((0.52 * veil_floor + 0.28 * veil_median + 0.20 * cap_factor) * flat_boost).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DehazeCacheKey {
    source_id: u64,
    width: u32,
    height: u32,
    quality: RenderQuality,
}

struct CachedDehazeModel {
    sw: usize,
    sh: usize,
    atmo_lin: [f32; 3],
    /// Pre-refined unit-strength haze thickness map (0 = clear/sky, 1 = dense veil)
    veil_refined: Vec<f32>,
    sky_mask: Vec<f32>,
}

type DehazeCacheMap = Mutex<VecDeque<(DehazeCacheKey, Arc<CachedDehazeModel>)>>;

fn dehaze_cache() -> &'static DehazeCacheMap {
    static CACHE: OnceLock<DehazeCacheMap> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(4)))
}

fn get_or_build_dehaze_model(
    source_id: u64,
    linear: &[[f32; 3]],
    w: usize,
    h: usize,
    quality: RenderQuality,
) -> Arc<CachedDehazeModel> {
    let key = DehazeCacheKey {
        source_id,
        width: w as u32,
        height: h as u32,
        quality,
    };
    if source_id != 0 {
        let guard = dehaze_cache().lock();
        if let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key) {
            return Arc::clone(cached);
        }
    }

    let sub = match quality {
        RenderQuality::Preview => (w.max(h) / 360).clamp(1, 6),
        RenderQuality::Full => (w.max(h) / 600).clamp(1, 4),
    };
    let sw = w.div_ceil(sub);
    let sh = h.div_ceil(sub);
    let sn = sw * sh;

    let rows_small: Vec<Vec<[f32; 7]>> = (0..sh)
        .into_par_iter()
        .map(|sy| {
            let y0 = sy * sub;
            let y1 = (y0 + sub).min(h);
            let mut row_out = vec![[0.0f32; 7]; sw];
            for (sx, slot) in row_out.iter_mut().enumerate() {
                let x0 = sx * sub;
                let x1 = (x0 + sub).min(w);
                let mut ar = 0.0f32;
                let mut ag = 0.0f32;
                let mut ab = 0.0f32;
                let mut cnt = 0u32;
                for y in y0..y1 {
                    let row = &linear[y * w..(y + 1) * w];
                    for px in &row[x0..x1] {
                        ar += px[0];
                        ag += px[1];
                        ab += px[2];
                        cnt += 1;
                    }
                }
                let inv = 1.0 / cnt.max(1) as f32;
                let r = ar * inv;
                let g = ag * inv;
                let b = ab * inv;
                let sr = linear_to_srgb_f32(r);
                let sg = linear_to_srgb_f32(g);
                let sb = linear_to_srgb_f32(b);
                let mx = sr.max(sg).max(sb);
                let mn_s = sr.min(sg).min(sb);
                let sat = if mx > 1e-5 { (mx - mn_s) / mx } else { 0.0 };
                *slot = [
                    r,
                    g,
                    b,
                    r.min(g).min(b),
                    luma_rec709(sr, sg, sb),
                    sat,
                    (mx - sat).clamp(0.0, 1.0),
                ];
            }
            row_out
        })
        .collect();

    let mut sr = vec![0.0f32; sn];
    let mut sg = vec![0.0f32; sn];
    let mut sb = vec![0.0f32; sn];
    let mut s_min = vec![0.0f32; sn];
    let mut s_luma = vec![0.0f32; sn];
    let mut s_sat = vec![0.0f32; sn];
    let mut s_cap = vec![0.0f32; sn];
    for (sy, r_vec) in rows_small.iter().enumerate() {
        let base = sy * sw;
        for (sx, v) in r_vec.iter().enumerate() {
            let i = base + sx;
            sr[i] = v[0];
            sg[i] = v[1];
            sb[i] = v[2];
            s_min[i] = v[3];
            s_luma[i] = v[4];
            s_sat[i] = v[5];
            s_cap[i] = v[6];
        }
    }

    let patch_r = (sw.max(sh) / 48).clamp(2, 9);
    let dark_raw = min_filter_2d(&s_min, sw, sh, patch_r);

    // Top 0.3% dark-channel candidates for physical linear atmospheric light A (RapidRAW style)
    let mut order: Vec<usize> = (0..sn).collect();
    let top_k = (sn * 3 / 1000).clamp(4, 160).min(sn);
    order.select_nth_unstable_by(sn - top_k, |&a, &b| dark_raw[a].total_cmp(&dark_raw[b]));
    let mut best_cand: Vec<usize> = order[sn - top_k..].to_vec();
    best_cand.sort_unstable_by(|&a, &b| s_luma[b].total_cmp(&s_luma[a]));
    let pick_n = (best_cand.len() / 4).max(1);
    let mut atmo = [0.0f32; 3];
    for &i in &best_cand[..pick_n] {
        atmo[0] += sr[i];
        atmo[1] += sg[i];
        atmo[2] += sb[i];
    }
    let inv_pick = 1.0 / pick_n as f32;
    for ch in &mut atmo {
        *ch = (*ch * inv_pick).clamp(0.30, 0.98);
    }
    let atmo_avg = (atmo[0] + atmo[1] + atmo[2]) * (1.0 / 3.0);
    for ch in &mut atmo {
        *ch = *ch * 0.72 + atmo_avg * 0.28;
    }

    let mut norm_min = vec![0.0f32; sn];
    for i in 0..sn {
        norm_min[i] = (sr[i] / atmo[0])
            .min(sg[i] / atmo[1])
            .min(sb[i] / atmo[2])
            .clamp(0.0, 1.0);
    }
    let dark_norm = min_filter_2d(&norm_min, sw, sh, patch_r);

    let stat_r = (patch_r * 2).max(4);
    let mean_l = box_filter_f32(&s_luma, sw, sh, stat_r);
    let luma_sq: Vec<f32> = s_luma.iter().map(|v| v * v).collect();
    let mean_l2 = box_filter_f32(&luma_sq, sw, sh, stat_r);

    let mut veil_raw = vec![0.0f32; sn];
    let mut sky_mask = vec![0.0f32; sn];
    for i in 0..sn {
        let var = (mean_l2[i] - mean_l[i] * mean_l[i]).max(0.0);
        let sky = smoothstep(0.68, 0.88, mean_l[i])
            * (1.0 - smoothstep(0.0006, 0.0045, var))
            * smoothstep(0.25, 0.65, 1.0 - s_sat[i]);
        sky_mask[i] = sky;
        // Blend physical linear DCP with CAP haze thickness, damped smoothly inside sky regions
        let raw_v = (0.76 * dark_norm[i] + 0.24 * s_cap[i]).clamp(0.0, 1.0);
        veil_raw[i] = raw_v * (1.0 - 0.72 * sky);
    }

    let guide_r = (patch_r * 3).clamp(6, 24);
    let veil_refined = fast_guided_filter(&s_luma, &veil_raw, sw, sh, guide_r, 0.002, 1);

    let model = Arc::new(CachedDehazeModel {
        sw,
        sh,
        atmo_lin: atmo,
        veil_refined,
        sky_mask,
    });
    if source_id != 0 {
        let mut guard = dehaze_cache().lock();
        if guard.len() >= 4 {
            guard.pop_front();
        }
        guard.push_back((key, Arc::clone(&model)));
    }
    model
}

/// Applies linear-light DCP + CAP + Sky-Protected Dehaze with RawTherapee-inspired
/// `satBlend` (luminance/RGB blend) and RapidRAW chroma clamping (`HZ_CHROMA_MAX = 1.45`).
pub fn apply_dehaze_linear(
    linear: &mut [[f32; 3]],
    source_id: u64,
    width: u32,
    height: u32,
    dehaze: f32,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let dehaze = dehaze.clamp(-100.0, 100.0);
    if dehaze.abs() < 1e-4 {
        return Ok(());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let w = width as usize;
    let h = height as usize;

    // Negative dehaze adds soft linear atmospheric haze veil
    if dehaze < 0.0 {
        let strength = (-dehaze / 100.0).clamp(0.0, 1.0);
        let veil = [0.76f32, 0.80f32, 0.86f32];
        return linear
            .par_chunks_mut(w)
            .enumerate()
            .try_for_each(|(y, row)| {
                if (y & 31) == 0 && cancel.is_some_and(CancelToken::is_cancelled) {
                    return Err(AdjustError::Cancelled);
                }
                for px in row.iter_mut() {
                    let y_l = luma_rec709(px[0], px[1], px[2]);
                    let alpha = strength * (0.24 + 0.44 * (1.0 - linear_to_srgb_f32(y_l) * 0.55));
                    let inv = 1.0 - alpha;
                    px[0] = (px[0] * inv + veil[0] * alpha).max(0.0);
                    px[1] = (px[1] * inv + veil[1] * alpha).max(0.0);
                    px[2] = (px[2] * inv + veil[2] * alpha).max(0.0);
                }
                Ok(())
            });
    }

    let strength = (dehaze / 100.0).clamp(0.0, 1.0);
    let model = get_or_build_dehaze_model(source_id, linear, w, h, quality);

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let sw = model.sw;
    let sh = model.sh;
    let atmo = model.atmo_lin;
    let atmo_y = luma_rec709(atmo[0], atmo[1], atmo[2]).max(0.20);
    let omega = 0.90 * strength;
    let t_min = (0.42 - 0.22 * strength).clamp(0.18, 0.50);
    let lift_comp = 1.0 + 0.12 * strength;

    let sx_scale = if w > 1 { (sw - 1) as f32 / (w - 1) as f32 } else { 0.0 };
    let sy_scale = if h > 1 { (sh - 1) as f32 / (h - 1) as f32 } else { 0.0 };
    let x_coords: Vec<(usize, usize, f32)> = (0..w)
        .map(|x| {
            let fx = (x as f32 * sx_scale).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            (x0, x1, fx - x0 as f32)
        })
        .collect();

    linear
        .par_chunks_mut(w)
        .enumerate()
        .try_for_each(|(y, row)| {
            if (y & 31) == 0 && cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(AdjustError::Cancelled);
            }
            let fy = (y as f32 * sy_scale).clamp(0.0, (sh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let ty = fy - y0 as f32;
            let v0 = &model.veil_refined[y0 * sw..(y0 + 1) * sw];
            let v1 = &model.veil_refined[y1 * sw..(y1 + 1) * sw];
            let s0 = &model.sky_mask[y0 * sw..(y0 + 1) * sw];
            let s1 = &model.sky_mask[y1 * sw..(y1 + 1) * sw];

            for (x, px) in row.iter_mut().enumerate() {
                let (x0, x1, tx) = x_coords[x];
                let veil = {
                    let top = v0[x0] + (v0[x1] - v0[x0]) * tx;
                    let bot = v1[x0] + (v1[x1] - v1[x0]) * tx;
                    (top + (bot - top) * ty).clamp(0.0, 1.0)
                };
                let sky = {
                    let top = s0[x0] + (s0[x1] - s0[x0]) * tx;
                    let bot = s1[x0] + (s1[x1] - s1[x0]) * tx;
                    (top + (bot - top) * ty).clamp(0.0, 1.0)
                };

                let r = px[0];
                let g = px[1];
                let b = px[2];
                // RawTherapee-style anti-negative lower bound tl = 1.001 - min(c/A)
                let min_ratio = (r / atmo[0]).min(g / atmo[1]).min(b / atmo[2]).clamp(0.0, 1.0);
                let tl = (1.001 - min_ratio).clamp(t_min, 1.0);
                let sky_floor = 0.78 + 0.14 * (1.0 - strength);
                let t = (1.0 - omega * veil)
                    .max(t_min)
                    .max(tl * 0.55)
                    .max(sky * sky_floor)
                    .clamp(t_min, 1.0);
                let inv_t = 1.0 / t;

                // Physical linear RGB radiance recovery
                let jr = (((r - atmo[0]) * inv_t + atmo[0]) * lift_comp).max(0.0);
                let jg = (((g - atmo[1]) * inv_t + atmo[1]) * lift_comp).max(0.0);
                let jb = (((b - atmo[2]) * inv_t + atmo[2]) * lift_comp).max(0.0);

                // RawTherapee `satBlend`: blend physical RGB dehaze with luminance-only dehaze
                // so strong dehaze restores crisp depth without exploding chromatic noise!
                let y_in = luma_rec709(r, g, b).max(1e-5);
                let y_out = (((y_in - atmo_y) * inv_t + atmo_y) * lift_comp).max(0.0);
                let luma_ratio = (y_out / y_in).clamp(0.0, 3.5);
                let lr = r * luma_ratio;
                let lg = g * luma_ratio;
                let lb = b * luma_ratio;

                // 68% physical RGB + 32% luminance-only blend, plus RapidRAW chroma ratio guard
                let mut out_r = jr * 0.68 + lr * 0.32;
                let mut out_g = jg * 0.68 + lg * 0.32;
                let mut out_b = jb * 0.68 + lb * 0.32;

                let c_in = r.max(g).max(b) - r.min(g).min(b);
                let c_out = out_r.max(out_g).max(out_b) - out_r.min(out_g).min(out_b);
                let max_c_allowed = c_in * 1.48 + 0.03;
                if c_out > max_c_allowed && c_out > 1e-5 {
                    let oy = luma_rec709(out_r, out_g, out_b);
                    let k = max_c_allowed / c_out;
                    out_r = (oy + (out_r - oy) * k).max(0.0);
                    out_g = (oy + (out_g - oy) * k).max(0.0);
                    out_b = (oy + (out_b - oy) * k).max(0.0);
                }

                px[0] = out_r;
                px[1] = out_g;
                px[2] = out_b;
            }
            Ok(())
        })
}
