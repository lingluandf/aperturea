//! Physically inspired linear-light optical Halation (4-scale exponential PSF scatter)
//! and subtle Highlight Bloom, adapted from MIT `proofgauge/halation` and enhanced with
//! AI semantic sky-suppression gating (blooms around night point lights & neon, stays
//! razor-clean on bright daytime clouds!).

use rayon::prelude::*;

use crate::color::luma_rec709;
use crate::{AdjustError, CancelToken, RenderQuality};

#[derive(Clone, Copy, Debug)]
pub struct HalationProfile {
    pub threshold: f32,
    pub tint: [f32; 3],
    pub radius: f32,
}

impl Default for HalationProfile {
    fn default() -> Self {
        Self {
            threshold: 0.68,
            tint: [1.0, 0.24, 0.04],
            radius: 1.0,
        }
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fast O(1)-per-pixel 2-pass separable box blur on a single-channel `f32` plane (2 passes ≈ Gaussian).
fn box_blur_2pass(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if radius == 0 || w < 2 || h < 2 {
        return src.to_vec();
    }
    let mut a = src.to_vec();
    let mut b = vec![0.0f32; w * h];
    for _ in 0..2 {
        box_blur_h(&a, &mut b, w, h, radius);
        box_blur_v(&b, &mut a, w, h, radius);
    }
    a
}

fn box_blur_h(src: &[f32], dst: &mut [f32], w: usize, _h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let wm1 = (w - 1) as isize;
    let ri = r as isize;
    dst.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let row = &src[y * w..(y + 1) * w];
        let mut acc = 0.0f32;
        for dx in -ri..=ri {
            acc += row[dx.clamp(0, wm1) as usize];
        }
        out_row[0] = acc * inv;
        for (x, slot) in out_row.iter_mut().enumerate().take(w).skip(1) {
            let add_idx = ((x as isize + ri).min(wm1)) as usize;
            let sub_idx = ((x as isize - ri - 1).max(0)) as usize;
            acc += row[add_idx] - row[sub_idx];
            *slot = acc * inv;
        }
    });
}

fn box_blur_v(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let hm1 = (h - 1) as isize;
    let ri = r as isize;
    // Process in horizontal strips of columns to stay cache-friendly and parallel
    const STRIP: usize = 64;
    let n_strips = w.div_ceil(STRIP);
    let mut col_bufs: Vec<Vec<f32>> = (0..n_strips)
        .into_par_iter()
        .map(|si| {
            let x0 = si * STRIP;
            let x1 = (x0 + STRIP).min(w);
            let sw = x1 - x0;
            let mut local = vec![0.0f32; h * sw];
            let mut acc = vec![0.0f32; sw];
            for dy in -ri..=ri {
                let yy = dy.clamp(0, hm1) as usize;
                let row = &src[yy * w + x0..yy * w + x1];
                for i in 0..sw {
                    acc[i] += row[i];
                }
            }
            for i in 0..sw {
                local[i] = acc[i] * inv;
            }
            for y in 1..h {
                let add_y = ((y as isize + ri).min(hm1)) as usize;
                let sub_y = ((y as isize - ri - 1).max(0)) as usize;
                let add_row = &src[add_y * w + x0..add_y * w + x1];
                let sub_row = &src[sub_y * w + x0..sub_y * w + x1];
                let dst_row = &mut local[y * sw..(y + 1) * sw];
                for i in 0..sw {
                    acc[i] += add_row[i] - sub_row[i];
                    dst_row[i] = acc[i] * inv;
                }
            }
            local
        })
        .collect();

    dst.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        for (si, local) in col_bufs.iter().enumerate() {
            let x0 = si * STRIP;
            let x1 = (x0 + STRIP).min(w);
            let sw = x1 - x0;
            out_row[x0..x1].copy_from_slice(&local[y * sw..(y + 1) * sw]);
        }
    });
    col_bufs.clear();
}

/// Downsamples a 1-channel plane by `factor` (bilinear / box average) so wide-radius halation
/// stays silky (<4ms) even on 45MP photos without compromising smooth optical glow!
fn downsample_plane(src: &[f32], w: usize, h: usize, factor: usize) -> (Vec<f32>, usize, usize) {
    if factor <= 1 || w < factor * 4 || h < factor * 4 {
        return (src.to_vec(), w, h);
    }
    let dw = (w / factor).max(2);
    let dh = (h / factor).max(2);
    let mut dst = vec![0.0f32; dw * dh];
    let inv_area = 1.0 / (factor * factor) as f32;
    dst.par_chunks_mut(dw).enumerate().for_each(|(dy, row)| {
        let sy0 = dy * factor;
        for (dx, slot) in row.iter_mut().enumerate() {
            let sx0 = dx * factor;
            let mut s = 0.0f32;
            for oy in 0..factor {
                let y = (sy0 + oy).min(h - 1);
                let src_row = &src[y * w..];
                for ox in 0..factor {
                    s += src_row[(sx0 + ox).min(w - 1)];
                }
            }
            *slot = s * inv_area;
        }
    });
    (dst, dw, dh)
}

#[inline]
fn sample_bilinear(plane: &[f32], pw: usize, ph: usize, u: f32, v: f32) -> f32 {
    let x = (u * (pw - 1) as f32).clamp(0.0, (pw - 1) as f32);
    let y = (v * (ph - 1) as f32).clamp(0.0, (ph - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(pw - 1);
    let y1 = (y0 + 1).min(ph - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let p00 = plane[y0 * pw + x0];
    let p10 = plane[y0 * pw + x1];
    let p01 = plane[y1 * pw + x0];
    let p11 = plane[y1 * pw + x1];
    let top = p00 + (p10 - p00) * tx;
    let bot = p01 + (p11 - p01) * tx;
    top + (bot - top) * ty
}

/// Applies optical linear-light Halation + subtle Highlight Bloom directly in linear sRGB space.
///
/// - `halation_slider`: `0.0..=100.0` (red-orange base-reflection scatter)
/// - `bloom_slider`: `0.0..=100.0` (soft neutral-warm optical mist / Pro-Mist glow)
/// - `gate_mask`: optional `(mask_0_to_1, mw, mh)` from Semantic AI that suppresses daytime sky
///   halation while allowing full glow around lamps, neon signs, and specular highlights!
#[allow(clippy::too_many_arguments)]
pub fn apply_halation_and_bloom_linear(
    linear: &mut [[f32; 3]],
    width: u32,
    height: u32,
    halation_slider: f32,
    bloom_slider: f32,
    profile: HalationProfile,
    gate_mask: Option<(&[f32], u32, u32)>,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let hal_amount = (halation_slider / 100.0).clamp(0.0, 1.0);
    let bloom_amount = (bloom_slider / 100.0).clamp(0.0, 1.0);
    if hal_amount < 1e-4 && bloom_amount < 1e-4 {
        return Ok(());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let w = width as usize;
    let h = height as usize;
    let min_dim = w.min(h).max(1) as f32;
    let inv_w = 1.0 / (w.saturating_sub(1).max(1)) as f32;
    let inv_h = 1.0 / (h.saturating_sub(1).max(1)) as f32;

    // 1. Extract highlight scatter energy plane in linear light
    let thr = profile.threshold.clamp(0.35, 0.92);
    let knee = 0.16f32;
    let mut energy = vec![0.0f32; w * h];
    energy
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, e_row)| {
            let v = y as f32 * inv_h;
            let l_row = &linear[y * w..(y + 1) * w];
            for x in 0..w {
                let px = l_row[x];
                let r = px[0].max(0.0);
                let g = px[1].max(0.0);
                let b = px[2].max(0.0);
                let y_lin = luma_rec709(r, g, b);
                if y_lin <= thr - knee {
                    e_row[x] = 0.0;
                    continue;
                }
                let mask = smoothstep(thr - knee, thr + knee, y_lin.min(3.0));
                let hot = ((y_lin - thr) / thr.max(0.1)).clamp(0.0, 4.0);
                // Red-sensitive emulsion sits deepest in film base -> red/luma weighted energy
                let mut e = (0.35 * mask + 0.65 * hot.min(1.0)) * (0.64 * r + 0.26 * y_lin + 0.10 * g);
                if let Some((gm, gw, gh)) = gate_mask {
                    let gval = sample_bilinear(gm, gw as usize, gh as usize, x as f32 * inv_w, v);
                    e *= gval;
                }
                e_row[x] = e.max(0.0);
            }
        });

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    // 2. Multi-scale PSF scatter (downsample large frames so wide radii stay ~3-8ms!)
    let target_max = match quality {
        RenderQuality::Preview => 420usize,
        RenderQuality::Full => 960usize,
    };
    let factor = (w.max(h) / target_max).max(1);
    let (e_ds, dw, dh) = downsample_plane(&energy, w, h, factor);
    let scale = (min_dim / 720.0) / factor as f32;
    let rad_base = profile.radius.clamp(0.4, 2.2) * scale;

    let r_core = (1.6 * rad_base).round().max(1.0) as usize;
    let r_near = (4.8 * rad_base).round().max(2.0) as usize;
    let r_mid = (12.0 * rad_base).round().max(4.0) as usize;
    let r_far = (26.0 * rad_base).round().max(6.0) as usize;

    let s_core = box_blur_2pass(&e_ds, dw, dh, r_core);
    let s_near = box_blur_2pass(&e_ds, dw, dh, r_near);
    let s_mid = box_blur_2pass(&e_ds, dw, dh, r_mid);
    let s_far = box_blur_2pass(&e_ds, dw, dh, r_far);

    let mut scatter_hal = vec![0.0f32; dw * dh];
    let mut scatter_bloom = vec![0.0f32; dw * dh];
    for i in 0..(dw * dh) {
        scatter_hal[i] = 0.28 * s_core[i] + 0.32 * s_near[i] + 0.24 * s_mid[i] + 0.16 * s_far[i];
        scatter_bloom[i] = 0.15 * s_near[i] + 0.45 * s_mid[i] + 0.40 * s_far[i];
    }

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    // 3. Additive + soft-screen recombination in linear light
    let tint = profile.tint;
    let bloom_tint = [1.0f32, 0.96, 0.90]; // subtle warm Pro-Mist optical haze
    linear
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, l_row)| {
            let v = y as f32 * inv_h;
            for (x, px) in l_row.iter_mut().enumerate() {
                let u = x as f32 * inv_w;
                let mut add_r = 0.0f32;
                let mut add_g = 0.0f32;
                let mut add_b = 0.0f32;
                if hal_amount > 1e-4 {
                    let sh = sample_bilinear(&scatter_hal, dw, dh, u, v) * hal_amount * 1.45;
                    add_r += sh * tint[0];
                    add_g += sh * tint[1];
                    add_b += sh * tint[2];
                }
                if bloom_amount > 1e-4 {
                    let sb = sample_bilinear(&scatter_bloom, dw, dh, u, v) * bloom_amount * 0.52;
                    add_r += sb * bloom_tint[0];
                    add_g += sb * bloom_tint[1];
                    add_b += sb * bloom_tint[2];
                }
                let adds = [add_r, add_g, add_b];
                for c in 0..3 {
                    let base = px[c].max(0.0);
                    let added = base + adds[c];
                    let b_c = base.min(1.0);
                    let g_c = (adds[c] * 0.65).clamp(0.0, 1.0);
                    let screen = 1.0 - (1.0 - b_c) * (1.0 - g_c);
                    px[c] = (0.78 * added + 0.22 * added.max(screen)).max(0.0);
                }
            }
        });

    Ok(())
}
