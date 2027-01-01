//! O(N) separable box filter, He & Sun Fast Guided Filter with thread-safe `SourceSpatialCache`,
//! linear `log2(Y)` Highlights/Shadows (with highlight clip-hold & shadow micro-contrast pop),
//! noise-gated Clarity & Sharpening, and smooth radial Vignette.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use rayon::prelude::*;

use crate::color::{linear_to_srgb_f32, luma_rec709};
use crate::{AdjustError, AdjustmentParams, CancelToken, RenderQuality};

/// Exact O(W*H) separable box filter with clamped border padding (f64 accumulator avoids drift).
pub fn box_filter_f32(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if w == 0 || h == 0 || radius == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![0.0f32; w * h];
    let diam = (2 * radius + 1) as f64;
    let inv_diam = 1.0 / diam;

    tmp.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let row = &src[y * w..(y + 1) * w];
        let mut acc = 0.0f64;
        for dx in -(radius as isize)..=(radius as isize) {
            let x = dx.clamp(0, (w - 1) as isize) as usize;
            acc += row[x] as f64;
        }
        out_row[0] = (acc * inv_diam) as f32;
        for (x, slot) in out_row.iter_mut().enumerate().take(w).skip(1) {
            let remove_x = (x as isize - radius as isize - 1).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x + radius).min(w - 1);
            acc += row[add_x] as f64 - row[remove_x] as f64;
            *slot = (acc * inv_diam) as f32;
        }
    });

    let mut dst = vec![0.0f32; w * h];
    let stripe_w = 64usize;
    let num_stripes = w.div_ceil(stripe_w);
    let stripes: Vec<Vec<f32>> = (0..num_stripes)
        .into_par_iter()
        .map(|s| {
            let x0 = s * stripe_w;
            let x1 = (x0 + stripe_w).min(w);
            let sw = x1 - x0;
            let mut buf = vec![0.0f32; sw * h];
            let mut acc = vec![0.0f64; sw];

            for dy in -(radius as isize)..=(radius as isize) {
                let y = dy.clamp(0, (h - 1) as isize) as usize;
                let row = &tmp[y * w + x0..y * w + x1];
                for i in 0..sw {
                    acc[i] += row[i] as f64;
                }
            }
            for i in 0..sw {
                buf[i] = (acc[i] * inv_diam) as f32;
            }
            for y in 1..h {
                let remove_y =
                    (y as isize - radius as isize - 1).clamp(0, (h - 1) as isize) as usize;
                let add_y = (y + radius).min(h - 1);
                let rem_row = &tmp[remove_y * w + x0..remove_y * w + x1];
                let add_row = &tmp[add_y * w + x0..add_y * w + x1];
                let out_row = &mut buf[y * sw..(y + 1) * sw];
                for i in 0..sw {
                    acc[i] += add_row[i] as f64 - rem_row[i] as f64;
                    out_row[i] = (acc[i] * inv_diam) as f32;
                }
            }
            buf
        })
        .collect();

    dst.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        for (s, buf) in stripes.iter().enumerate() {
            let x0 = s * stripe_w;
            let x1 = (x0 + stripe_w).min(w);
            let sw = x1 - x0;
            out_row[x0..x1].copy_from_slice(&buf[y * sw..(y + 1) * sw]);
        }
    });

    dst
}

pub fn downsample_box_f32(
    src: &[f32],
    w: usize,
    h: usize,
    factor: usize,
) -> (Vec<f32>, usize, usize) {
    if factor <= 1 || w < factor * 2 || h < factor * 2 {
        return (src.to_vec(), w, h);
    }
    let sw = w.div_ceil(factor);
    let sh = h.div_ceil(factor);
    let mut dst = vec![0.0f32; sw * sh];
    dst.par_chunks_mut(sw).enumerate().for_each(|(sy, out_row)| {
        let y0 = sy * factor;
        let y1 = (y0 + factor).min(h);
        for (sx, slot) in out_row.iter_mut().enumerate() {
            let x0 = sx * factor;
            let x1 = (x0 + factor).min(w);
            let mut sum = 0.0f32;
            let mut cnt = 0u32;
            for y in y0..y1 {
                let row = &src[y * w..];
                for &val in &row[x0..x1] {
                    sum += val;
                    cnt += 1;
                }
            }
            *slot = sum / cnt.max(1) as f32;
        }
    });
    (dst, sw, sh)
}

#[inline]
fn sample_bilinear_rows(r0: &[f32], r1: &[f32], x0: usize, x1: usize, tx: f32, ty: f32) -> f32 {
    let top = r0[x0] + (r0[x1] - r0[x0]) * tx;
    let bot = r1[x0] + (r1[x1] - r1[x0]) * tx;
    top + (bot - top) * ty
}

fn guided_filter_coeffs(
    g_s: &[f32],
    p_s: &[f32],
    sw: usize,
    sh: usize,
    r_s: usize,
    eps: f32,
) -> (Vec<f32>, Vec<f32>) {
    let same = std::ptr::eq(g_s.as_ptr(), p_s.as_ptr());
    let mean_i = box_filter_f32(g_s, sw, sh, r_s);
    let mean_p = if same {
        mean_i.clone()
    } else {
        box_filter_f32(p_s, sw, sh, r_s)
    };

    let n = sw * sh;
    let mut ii = vec![0.0f32; n];
    for idx in 0..n {
        ii[idx] = g_s[idx] * g_s[idx];
    }
    let corr_i = box_filter_f32(&ii, sw, sh, r_s);
    let corr_ip = if same {
        corr_i.clone()
    } else {
        let mut ip = vec![0.0f32; n];
        for idx in 0..n {
            ip[idx] = g_s[idx] * p_s[idx];
        }
        box_filter_f32(&ip, sw, sh, r_s)
    };

    let mut a = vec![0.0f32; n];
    let mut b = vec![0.0f32; n];
    for idx in 0..n {
        let var_i = (corr_i[idx] - mean_i[idx] * mean_i[idx]).max(0.0);
        let cov_ip = corr_ip[idx] - mean_i[idx] * mean_p[idx];
        let ai = cov_ip / (var_i + eps);
        a[idx] = ai;
        b[idx] = mean_p[idx] - ai * mean_i[idx];
    }

    let mean_a = box_filter_f32(&a, sw, sh, r_s);
    let mean_b = box_filter_f32(&b, sw, sh, r_s);
    (mean_a, mean_b)
}

/// Fast Guided Filter (He & Sun 2015) used for transmission refinement.
pub fn fast_guided_filter(
    guide: &[f32],
    input: &[f32],
    w: usize,
    h: usize,
    radius: usize,
    eps: f32,
    subsample: usize,
) -> Vec<f32> {
    let actual_sub = if w < 128 || h < 128 {
        1
    } else {
        subsample.max(1)
    };
    let (g_s, sw, sh) = downsample_box_f32(guide, w, h, actual_sub);
    let same = std::ptr::eq(guide.as_ptr(), input.as_ptr());
    let (mean_a, mean_b) = if same {
        guided_filter_coeffs(&g_s, &g_s, sw, sh, (radius / actual_sub).max(1), eps)
    } else {
        let (p_s, _, _) = downsample_box_f32(input, w, h, actual_sub);
        guided_filter_coeffs(&g_s, &p_s, sw, sh, (radius / actual_sub).max(1), eps)
    };

    let mut out = vec![0.0f32; w * h];
    if actual_sub == 1 {
        out.par_iter_mut().enumerate().for_each(|(i, slot)| {
            *slot = mean_a[i] * guide[i] + mean_b[i];
        });
    } else {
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
        out.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
            let fy = (y as f32 * sy_scale).clamp(0.0, (sh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let ty = fy - y0 as f32;
            let a0 = &mean_a[y0 * sw..(y0 + 1) * sw];
            let a1 = &mean_a[y1 * sw..(y1 + 1) * sw];
            let b0 = &mean_b[y0 * sw..(y0 + 1) * sw];
            let b1 = &mean_b[y1 * sw..(y1 + 1) * sw];
            let g_row = &guide[y * w..(y + 1) * w];
            for (x, slot) in out_row.iter_mut().enumerate() {
                let (x0, x1, tx) = x_coords[x];
                let ma = sample_bilinear_rows(a0, a1, x0, x1, tx, ty);
                let mb = sample_bilinear_rows(b0, b1, x0, x1, tx, ty);
                *slot = ma * g_row[x] + mb;
            }
        });
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GuidedCacheKey {
    source_id: u64,
    width: u32,
    height: u32,
    quality: RenderQuality,
    dehaze_bucket: i16,
}

struct CachedGuidedMaps {
    sw: usize,
    sh: usize,
    mean_a: Vec<f32>,
    mean_b: Vec<f32>,
}

type SpatialCacheMap = Mutex<VecDeque<(GuidedCacheKey, Arc<CachedGuidedMaps>)>>;

fn spatial_cache() -> &'static SpatialCacheMap {
    static CACHE: OnceLock<SpatialCacheMap> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(4)))
}

fn get_or_build_guided_maps(
    source_id: u64,
    linear: &[[f32; 3]],
    w: usize,
    h: usize,
    quality: RenderQuality,
    dehaze_bucket: i16,
) -> Arc<CachedGuidedMaps> {
    let key = GuidedCacheKey {
        source_id,
        width: w as u32,
        height: h as u32,
        quality,
        dehaze_bucket,
    };
    if source_id != 0 {
        let guard = spatial_cache().lock();
        if let Some((_, cached)) = guard.iter().find(|(k, _)| *k == key) {
            return Arc::clone(cached);
        }
    }

    let sub = if w < 128 || h < 128 {
        1
    } else {
        match quality {
            RenderQuality::Preview => 4,
            RenderQuality::Full => 2,
        }
    };
    let sw = w.div_ceil(sub);
    let sh = h.div_ceil(sub);

    // Downsample perceptual luminance directly from linear RGB (zero full-res intermediate plane!)
    let mut g_s = vec![0.0f32; sw * sh];
    g_s.par_chunks_mut(sw).enumerate().for_each(|(sy, out_row)| {
        let y0 = sy * sub;
        let y1 = (y0 + sub).min(h);
        for (sx, slot) in out_row.iter_mut().enumerate() {
            let x0 = sx * sub;
            let x1 = (x0 + sub).min(w);
            let mut sum = 0.0f32;
            let mut cnt = 0u32;
            for y in y0..y1 {
                let row = &linear[y * w..(y + 1) * w];
                for px in &row[x0..x1] {
                    let y_lin = luma_rec709(px[0], px[1], px[2]);
                    sum += linear_to_srgb_f32(y_lin);
                    cnt += 1;
                }
            }
            *slot = sum / cnt.max(1) as f32;
        }
    });

    let radius = (w.max(h) / 40).clamp(6, 48);
    let r_s = (radius / sub).max(1);
    let (mean_a, mean_b) = guided_filter_coeffs(&g_s, &g_s, sw, sh, r_s, 0.024);

    let entry = Arc::new(CachedGuidedMaps {
        sw,
        sh,
        mean_a,
        mean_b,
    });
    if source_id != 0 {
        let mut guard = spatial_cache().lock();
        if guard.len() >= 4 {
            guard.pop_front();
        }
        guard.push_back((key, Arc::clone(&entry)));
    }
    entry
}

/// Applies scene-referred linear Highlights, Shadows (with highlight clip-hold & shadow pop),
/// midtone Clarity, noise-gated Sharpening, and smooth radial Vignette in a single fused pass.
pub fn apply_local_ops_linear(
    linear: &mut [[f32; 3]],
    source_id: u64,
    width: u32,
    height: u32,
    params: &AdjustmentParams,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let p = params.clamped();
    let basic_on = p.enabled_basic;
    let detail_on = p.enabled_detail_grade;

    let hi_param = if basic_on { p.highlights / 100.0 } else { 0.0 };
    let sh_param = if basic_on { p.shadows / 100.0 } else { 0.0 };
    let cl_param = if detail_on { p.clarity / 100.0 } else { 0.0 };
    let sharp_param = if detail_on { p.sharpen / 100.0 } else { 0.0 };
    let vig_param = if detail_on { p.vignette / 100.0 } else { 0.0 };

    let needs_guided = hi_param.abs() > 1e-4
        || sh_param.abs() > 1e-4
        || cl_param.abs() > 1e-4
        || sharp_param > 1e-4;
    if !needs_guided && vig_param.abs() < 1e-4 {
        return Ok(());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let w = width as usize;
    let h = height as usize;

    let dehaze_bucket = if detail_on {
        (p.dehaze * 2.0).round() as i16
    } else {
        0
    };
    let maps = needs_guided.then(|| {
        get_or_build_guided_maps(source_id, linear, w, h, quality, dehaze_bucket)
    });

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    // Optional high-frequency snapshot for noise-gated unsharp masking (only allocated if sharpen > 0)
    let sharp_luma: Option<Vec<f32>> = if sharp_param > 1e-4 {
        let mut yl = vec![0.0f32; w * h];
        yl.par_iter_mut()
            .zip(linear.par_iter())
            .for_each(|(slot, px)| {
                *slot = linear_to_srgb_f32(luma_rec709(px[0], px[1], px[2]));
            });
        Some(yl)
    } else {
        None
    };

    let (sw, sh, x_coords, sy_scale) = if let Some(ref m) = maps {
        let sx_scale = if w > 1 { (m.sw - 1) as f32 / (w - 1) as f32 } else { 0.0 };
        let sy = if h > 1 { (m.sh - 1) as f32 / (h - 1) as f32 } else { 0.0 };
        let xc: Vec<(usize, usize, f32)> = (0..w)
            .map(|x| {
                let fx = (x as f32 * sx_scale).clamp(0.0, (m.sw - 1) as f32);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(m.sw - 1);
                (x0, x1, fx - x0 as f32)
            })
            .collect();
        (m.sw, m.sh, xc, sy)
    } else {
        (1, 1, Vec::new(), 0.0)
    };

    let has_sh = sh_param.abs() > 1e-4;
    let has_hi = hi_param.abs() > 1e-4;
    let has_cl = cl_param.abs() > 1e-4;
    let has_vig = vig_param.abs() > 1e-4;
    let inv_half_w = 2.0 / (w.max(1) as f32);
    let inv_half_h = 2.0 / (h.max(1) as f32);

    linear
        .par_chunks_mut(w)
        .enumerate()
        .try_for_each(|(y, row)| {
            if (y & 31) == 0 && cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(AdjustError::Cancelled);
            }
            let ny = y as f32 * inv_half_h - 1.0;
            let (a0, a1, b0, b1, ty) = if let Some(ref m) = maps {
                let fy = (y as f32 * sy_scale).clamp(0.0, (sh - 1) as f32);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                (
                    &m.mean_a[y0 * sw..(y0 + 1) * sw],
                    &m.mean_a[y1 * sw..(y1 + 1) * sw],
                    &m.mean_b[y0 * sw..(y0 + 1) * sw],
                    &m.mean_b[y1 * sw..(y1 + 1) * sw],
                    fy - y0 as f32,
                )
            } else {
                (&[][..], &[][..], &[][..], &[][..], 0.0)
            };

            let ym = y.saturating_sub(1);
            let yp = (y + 1).min(h - 1);

            for (x, px) in row.iter_mut().enumerate() {
                let mut r = px[0];
                let mut g = px[1];
                let mut b = px[2];
                let y_lin = luma_rec709(r, g, b).max(0.0);

                if needs_guided {
                    let y_perc = linear_to_srgb_f32(y_lin);
                    let (x0, x1, tx) = x_coords[x];
                    let ma = sample_bilinear_rows(a0, a1, x0, x1, tx, ty);
                    let mb = sample_bilinear_rows(b0, b1, x0, x1, tx, ty);
                    let base = (ma * y_perc + mb).clamp(0.0, 1.0);
                    let detail = y_perc - base;

                    let mut ev_delta = 0.0f32;
                    // Shadows in log2(Y) space + subtle micro-contrast pop so lifted shadows stay punchy
                    if has_sh {
                        let t = (1.0 - (base / 0.60).clamp(0.0, 1.0)).powf(1.65);
                        ev_delta += sh_param * 3.15 * t;
                    }
                    // Highlights in log2(Y) space + RapidRAW-style clip-hold prevents gray flat blobs
                    if has_hi {
                        let t = ((base - 0.40) / 0.60).clamp(0.0, 1.0).powf(1.65);
                        let clip_hold = if hi_param < 0.0 {
                            1.0 - 0.22 * ((base - 0.90) / 0.10).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        ev_delta += hi_param * 2.35 * t * clip_hold;
                    }

                    // Midtone-weighted Clarity + shadow pop (with noise-coring gate d^2 / (d^2 + core^2))
                    let mut detail_gain = 0.0f32;
                    if has_cl {
                        let mid_w = (4.0 * base * (1.0 - base)).clamp(0.0, 1.0);
                        let core = detail * detail / (detail * detail + 0.00025);
                        detail_gain += cl_param * 2.6 * mid_w * core;
                    }
                    if sh_param > 0.05 {
                        let sh_pop_w = (1.0 - (base / 0.50).clamp(0.0, 1.0)).powi(2);
                        detail_gain += sh_param * 0.45 * sh_pop_w;
                    }
                    ev_delta += (detail * detail_gain).clamp(-1.0, 1.15);

                    // Noise-gated 3x3 edge-aware sharpening
                    if let Some(ref yl) = sharp_luma {
                        let xm = x.saturating_sub(1);
                        let xp = (x + 1).min(w - 1);
                        let center = yl[y * w + x];
                        let avg_n = 0.25
                            * (yl[ym * w + x] + yl[yp * w + x] + yl[y * w + xm] + yl[y * w + xp]);
                        let hf = center - avg_n;
                        let hf2 = hf * hf;
                        // Coring suppresses flat shadow noise while keeping crisp real edges
                        let gate = hf2 / (hf2 + 0.00045);
                        ev_delta += (hf * sharp_param * 2.4 * gate).clamp(-0.65, 0.65);
                    }

                    let scale = 2.0_f32.powf(ev_delta.clamp(-2.8, 2.8));
                    r *= scale;
                    g *= scale;
                    b *= scale;
                }

                // Smooth optical radial vignette
                if has_vig {
                    let nx = x as f32 * inv_half_w - 1.0;
                    let r2 = (nx * nx + ny * ny) * 0.5;
                    let falloff = ((r2 - 0.14) / 0.86).clamp(0.0, 1.0).powf(1.6);
                    let vig_ev = vig_param * 2.15 * falloff;
                    let v_scale = 2.0_f32.powf(vig_ev);
                    r *= v_scale;
                    g *= v_scale;
                    b *= v_scale;
                }

                px[0] = r.max(0.0);
                px[1] = g.max(0.0);
                px[2] = b.max(0.0);
            }
            Ok(())
        })
}
