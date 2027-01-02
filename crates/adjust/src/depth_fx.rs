//! Pillar 1 & Pillar 3: 3D Depth Perception (`Depth Anything V2 Small`), Hair-Level Foreground
//! Matting (`MODNet FP16` + Depth Hybrid Fusion), Perceptual 3D Depth Relighting, and Layered
//! Optical Circle-of-Confusion Lens Blur (with foreground occlusion guard & specular bokeh bloom).

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use lumaview_codec::DecodedFrame;
use parking_lot::Mutex;
use rayon::prelude::*;

use crate::color::{linear_srgb_to_oklab, luma_rec709, oklab_to_linear_srgb};
use crate::guided::fast_guided_filter;
use crate::{AdjustError, CancelToken, RenderQuality};

/// Version tag embedded in bokeh mask cache keys so algorithm upgrades never reuse stale masks.
pub const BOKEH_MASK_VERSION: u32 = 2;

/// Normalized 3D relative inverse depth map (`0.0` = far background, `1.0` = nearest foreground),
/// typically `518×518` from `Depth Anything V2 Small FP16` on Intel AI Boost NPU / DirectML GPU.
#[derive(Clone, Debug)]
pub struct DepthField {
    pub width: u32,
    pub height: u32,
    /// Per-pixel normalized depth in `[0.0, 1.0]` (`1.0` = closest to camera).
    pub depth: Vec<f32>,
    /// Automatically detected focal plane depth of the primary subject in `[0.0, 1.0]`.
    pub auto_focus_depth: f32,
    /// Separation spread between foreground subject and background (`0.0..=1.0`).
    pub depth_contrast: f32,
}

/// High-resolution (`512×512`) foreground subject alpha matte (`16×` more pixels than legacy 128²),
/// combining `MODNet FP16` hair-level portrait matting with `Depth Anything V2` foreground salience
/// so BOTH human portraits and non-human subjects (pets, products, flowers) get crisp separation.
#[derive(Clone, Debug)]
pub struct SubjectMatte {
    pub width: u32,
    pub height: u32,
    /// Per-pixel soft foreground opacity in `[0.0, 1.0]`.
    pub alpha: Vec<f32>,
    /// True when produced by neural `MODNet FP16` hair-level matting.
    pub is_modnet_hair_grade: bool,
}

#[inline]
fn sample_f32_bilinear(buf: &[f32], mw: usize, mh: usize, u: f32, v: f32) -> f32 {
    let x = (u * (mw - 1) as f32).clamp(0.0, (mw - 1) as f32);
    let y = (v * (mh - 1) as f32).clamp(0.0, (mh - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(mw - 1);
    let y1 = (y0 + 1).min(mh - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let p00 = buf[y0 * mw + x0];
    let p10 = buf[y0 * mw + x1];
    let p01 = buf[y1 * mw + x0];
    let p11 = buf[y1 * mw + x1];
    let top = p00 + (p10 - p00) * tx;
    let bot = p01 + (p11 - p01) * tx;
    top + (bot - top) * ty
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Prepares `1 × 3 × 518 × 518` ImageNet-normalized NCHW float32 input for `Depth Anything V2 Small`.
pub fn preprocess_depth_518_nchw(frame: &DecodedFrame) -> Vec<f32> {
    const S: usize = 518;
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    preprocess_square_nchw(frame, S, MEAN, STD)
}

/// Prepares `1 × 3 × 512 × 512` `[-1, 1]`-normalized NCHW float32 input for `MODNet FP16`.
pub fn preprocess_modnet_512_nchw(frame: &DecodedFrame) -> Vec<f32> {
    const S: usize = 512;
    const MEAN: [f32; 3] = [0.5, 0.5, 0.5];
    const STD: [f32; 3] = [0.5, 0.5, 0.5];
    preprocess_square_nchw(frame, S, MEAN, STD)
}

fn preprocess_square_nchw(
    frame: &DecodedFrame,
    side: usize,
    mean: [f32; 3],
    std: [f32; 3],
) -> Vec<f32> {
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let src = frame.bgra_pixels.as_slice();
    let plane = side * side;
    let mut out = vec![0.0f32; 3 * plane];
    let (r_plane, gb) = out.split_at_mut(plane);
    let (g_plane, b_plane) = gb.split_at_mut(plane);

    let sx_scale = if side > 1 {
        (sw.saturating_sub(1)) as f32 / (side - 1) as f32
    } else {
        0.0
    };
    let sy_scale = if side > 1 {
        (sh.saturating_sub(1)) as f32 / (side - 1) as f32
    } else {
        0.0
    };
    let inv_std = [1.0 / std[0], 1.0 / std[1], 1.0 / std[2]];
    let inv255 = 1.0 / 255.0;

    r_plane
        .par_chunks_mut(side)
        .zip(g_plane.par_chunks_mut(side))
        .zip(b_plane.par_chunks_mut(side))
        .enumerate()
        .for_each(|(y, ((rr, gr), br))| {
            let fy = (y as f32 * sy_scale).clamp(0.0, (sh.saturating_sub(1)) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh.saturating_sub(1));
            let ty = fy - y0 as f32;
            let row0 = &src[y0 * sw * 4..(y0 + 1) * sw * 4];
            let row1 = &src[y1 * sw * 4..(y1 + 1) * sw * 4];
            for x in 0..side {
                let fx = (x as f32 * sx_scale).clamp(0.0, (sw.saturating_sub(1)) as f32);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(sw.saturating_sub(1));
                let tx = fx - x0 as f32;
                let i0 = x0 * 4;
                let i1 = x1 * 4;

                let b0 = row0[i0] as f32 + (row0[i1] as f32 - row0[i0] as f32) * tx;
                let b1 = row1[i0] as f32 + (row1[i1] as f32 - row1[i0] as f32) * tx;
                let g0 = row0[i0 + 1] as f32 + (row0[i1 + 1] as f32 - row0[i0 + 1] as f32) * tx;
                let g1 = row1[i0 + 1] as f32 + (row1[i1 + 1] as f32 - row1[i0 + 1] as f32) * tx;
                let r0 = row0[i0 + 2] as f32 + (row0[i1 + 2] as f32 - row0[i0 + 2] as f32) * tx;
                let r1 = row1[i0 + 2] as f32 + (row1[i1 + 2] as f32 - row1[i0 + 2] as f32) * tx;

                let r = (r0 + (r1 - r0) * ty) * inv255;
                let g = (g0 + (g1 - g0) * ty) * inv255;
                let b = (b0 + (b1 - b0) * ty) * inv255;

                rr[x] = (r - mean[0]) * inv_std[0];
                gr[x] = (g - mean[1]) * inv_std[1];
                br[x] = (b - mean[2]) * inv_std[2];
            }
        });

    out
}

impl DepthField {
    /// Builds a normalized `[0..1]` `DepthField` from raw `Depth Anything V2` output (`[1, H, W]`),
    /// using robust `p2..p98` percentile scaling and computing the primary subject's focal depth.
    pub fn build_from_raw(
        raw_depth: &[f32],
        width: u32,
        height: u32,
        subject_hint: Option<(&[f32], u32, u32)>,
    ) -> Option<Self> {
        let w = width as usize;
        let h = height as usize;
        let n = w.checked_mul(h)?;
        if w < 8 || h < 8 || raw_depth.len() < n {
            return None;
        }

        // Sample up to 4096 pixels to find robust p2 / p98 percentiles (<0.1ms)
        let step = (n / 4096).max(1);
        let mut samples: Vec<f32> = Vec::with_capacity(4096);
        let mut i = 0;
        while i < n {
            let v = raw_depth[i];
            if v.is_finite() {
                samples.push(v);
            }
            i += step;
        }
        if samples.len() < 16 {
            return None;
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        let p2 = samples[(samples.len() * 2) / 100];
        let p98 = samples[((samples.len() * 98) / 100).min(samples.len() - 1)];
        let span = (p98 - p2).max(1e-4);
        let inv_span = 1.0 / span;

        let mut depth = vec![0.0f32; n];
        for (dst, &src) in depth.iter_mut().zip(raw_depth[..n].iter()) {
            let v = if src.is_finite() { src } else { p2 };
            *dst = ((v - p2) * inv_span).clamp(0.0, 1.0);
        }

        // Estimate primary subject focal depth:
        // 1. If a portrait/subject matte or person mask exists with meaningful coverage, compute
        //    weighted upper-median depth inside the subject!
        // 2. Otherwise use a center-weighted foreground histogram peak (works for products/pets/scenery).
        let mut hist = [0.0f32; 64];
        let mut total_w = 0.0f32;
        if let Some((hint, hw, hh)) = subject_hint
            && hw >= 2
            && hh >= 2
            && hint.len() >= (hw as usize) * (hh as usize)
        {
            let step_xy = (w / 96).max(1);
            for y in (0..h).step_by(step_xy) {
                let v = y as f32 / (h - 1) as f32;
                for x in (0..w).step_by(step_xy) {
                    let u = x as f32 / (w - 1) as f32;
                    let sw = sample_f32_bilinear(hint, hw as usize, hh as usize, u, v);
                    if sw > 0.35 {
                        let d = depth[y * w + x];
                        let bin = ((d * 63.0).round() as usize).min(63);
                        let wgt = sw * sw;
                        hist[bin] += wgt;
                        total_w += wgt;
                    }
                }
            }
        }

        if total_w < 12.0 {
            hist.fill(0.0);
            total_w = 0.0;
            let step_xy = (w / 96).max(1);
            for y in (0..h).step_by(step_xy) {
                let dy = (y as f32 / (h - 1) as f32 - 0.50) * 2.0;
                for x in (0..w).step_by(step_xy) {
                    let dx = (x as f32 / (w - 1) as f32 - 0.50) * 2.0;
                    let r2 = dx * dx + dy * dy;
                    let center_w = (-r2 * 1.45).exp();
                    let d = depth[y * w + x];
                    // Mild bias toward closer foreground objects in the central 60% of the frame
                    let fg_bias = 0.35 + 0.65 * d;
                    let wgt = center_w * fg_bias;
                    let bin = ((d * 63.0).round() as usize).min(63);
                    hist[bin] += wgt;
                    total_w += wgt;
                }
            }
        }

        let mut acc = 0.0f32;
        let target = total_w * 0.58;
        let mut focus_bin = 42usize;
        for (b, &cnt) in hist.iter().enumerate() {
            acc += cnt;
            if acc >= target {
                focus_bin = b;
                break;
            }
        }
        let auto_focus_depth = (focus_bin as f32 / 63.0).clamp(0.18, 0.92);

        // Compute foreground/background separation spread
        let mut near_sum = 0.0f32;
        let mut far_sum = 0.0f32;
        let mut near_cnt = 0.0f32;
        let mut far_cnt = 0.0f32;
        for &d in depth.iter().step_by(step) {
            if d >= auto_focus_depth - 0.12 {
                near_sum += d;
                near_cnt += 1.0;
            } else {
                far_sum += d;
                far_cnt += 1.0;
            }
        }
        let depth_contrast = if near_cnt > 4.0 && far_cnt > 4.0 {
            ((near_sum / near_cnt) - (far_sum / far_cnt)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        Some(Self {
            width,
            height,
            depth,
            auto_focus_depth,
            depth_contrast,
        })
    }

    #[inline]
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        sample_f32_bilinear(&self.depth, self.width as usize, self.height as usize, u, v)
    }
}

impl SubjectMatte {
    /// Fuses high-resolution `MODNet FP16 (512×512)` hair-level alpha matte (for portraits) with
    /// `Depth Anything V2` foreground salience (for general objects/pets/products).
    pub fn build_from_modnet_and_depth(
        modnet: Option<(&[f32], u32, u32)>,
        depth: Option<&DepthField>,
        person_ratio: f32,
    ) -> Option<Self> {
        if let Some((raw, w, h)) = modnet {
            let n = (w as usize).checked_mul(h as usize)?;
            if w >= 16 && h >= 16 && raw.len() >= n {
                let mut alpha = vec![0.0f32; n];
                let mut fg_sum = 0.0f32;
                for (dst, &v) in alpha.iter_mut().zip(raw[..n].iter()) {
                    let a = if v.is_finite() {
                        v.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    *dst = a;
                    fg_sum += a;
                }
                let coverage = fg_sum / n as f32;
                // Only trust MODNet alpha when it found a plausible foreground (0.5%..95%)
                if (0.005..=0.95).contains(&coverage) {
                    // Gently suppress stray distant background false positives using 3D depth if available
                    if let Some(df) = depth
                        && df.depth_contrast > 0.22
                        && person_ratio < 0.04
                    {
                        let wu = w as usize;
                        let hu = h as usize;
                        let inv_w = 1.0 / (wu - 1) as f32;
                        let inv_h = 1.0 / (hu - 1) as f32;
                        for y in 0..hu {
                            let v = y as f32 * inv_h;
                            for x in 0..wu {
                                let d = df.sample(x as f32 * inv_w, v);
                                let gate = smoothstep(df.auto_focus_depth - 0.34, df.auto_focus_depth - 0.06, d);
                                alpha[y * wu + x] *= 0.35 + 0.65 * gate;
                            }
                        }
                    }
                    return Some(Self {
                        width: w,
                        height: h,
                        alpha,
                        is_modnet_hair_grade: true,
                    });
                }
            }
        }

        // General non-portrait fallback: derive crisp 518×518 foreground matte from 3D Depth!
        let df = depth?;
        if df.depth_contrast < 0.16 {
            return None;
        }
        let lo = (df.auto_focus_depth - 0.18).max(0.10);
        let hi = (df.auto_focus_depth + 0.06).min(0.95);
        let alpha = df
            .depth
            .iter()
            .map(|&d| smoothstep(lo, hi, d))
            .collect();
        Some(Self {
            width: df.width,
            height: df.height,
            alpha,
            is_modnet_hair_grade: false,
        })
    }

    #[inline]
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        sample_f32_bilinear(&self.alpha, self.width as usize, self.height as usize, u, v)
    }
}

/// Applies **3D Depth Relighting (`立体打光`, `-50..+50`)** in scene-referred linear `f32`:
/// - Positive values softly sculpt the foreground subject with highlight-protected key light
///   and deepen far background for natural Lightroom-class 3D separation & aerial perspective.
/// - Negative values lift background atmosphere and calm foreground punch for dreamy silhouettes.
#[allow(clippy::too_many_arguments)]
pub fn apply_depth_relight_linear(
    linear: &mut [[f32; 3]],
    width: u32,
    height: u32,
    amount: f32,
    focus_pos: f32,
    depth: Option<&DepthField>,
    matte: Option<&SubjectMatte>,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let amt = (amount / 50.0).clamp(-1.0, 1.0);
    if amt.abs() < 1e-3 || (depth.is_none() && matte.is_none()) {
        return Ok(());
    }
    let w = width as usize;
    let h = height as usize;
    if linear.len() != w * h || w == 0 || h == 0 {
        return Ok(());
    }
    let inv_w = 1.0 / (w.saturating_sub(1).max(1)) as f32;
    let inv_h = 1.0 / (h.saturating_sub(1).max(1)) as f32;
    let focus_d = match (focus_pos >= 0.0, depth) {
        (true, _) => focus_pos.clamp(0.0, 1.0),
        (false, Some(df)) => df.auto_focus_depth,
        (false, None) => 0.65,
    };

    linear
        .par_chunks_mut(w)
        .enumerate()
        .try_for_each(|(y, row)| {
            if y % 32 == 0 && cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(AdjustError::Cancelled);
            }
            let v = y as f32 * inv_h;
            for (x, px) in row.iter_mut().enumerate() {
                let u = x as f32 * inv_w;
                let d_val = depth.map(|df| df.sample(u, v));
                let m_val = matte.map(|sm| sm.sample(u, v));

                // Signed depth proximity `s ∈ [-1, +1]`: +1 on focused subject, -1 on distant bg
                let s = match (d_val, m_val) {
                    (Some(d), Some(m)) => {
                        let depth_prox = ((d - focus_d) * 2.4 + 0.15).clamp(-1.0, 1.0);
                        let matte_prox = m * 2.0 - 1.0;
                        // MODNet hair-level matte locks subject edges while depth sculpts background falloff
                        (matte_prox * 0.58 + depth_prox * 0.42).clamp(-1.0, 1.0)
                    }
                    (Some(d), None) => ((d - focus_d) * 2.5 + 0.10).clamp(-1.0, 1.0),
                    (None, Some(m)) => (m * 2.0 - 1.0).clamp(-1.0, 1.0),
                    (None, None) => 0.0,
                };

                let lum = luma_rec709(px[0], px[1], px[2]).max(0.0);
                // Highlight roll-off guard so positive key-light NEVER clips bright skin or clouds!
                let hi_guard = 1.0 - smoothstep(0.62, 1.05, lum);
                // Deep shadow guard so negative bg deepening NEVER crushes blacks to pure #000
                let lo_guard = smoothstep(0.008, 0.08, lum);

                let ev_shift = if s * amt > 0.0 {
                    // Key-light boost on foreground (or bg lift when amt < 0)
                    s * amt * 0.42 * (0.30 + 0.70 * hi_guard)
                } else {
                    // Background aerial deepening (or fg calm when amt < 0)
                    s * amt * 0.36 * (0.28 + 0.72 * lo_guard)
                };

                let gain = 2.0f32.powf(ev_shift);
                px[0] *= gain;
                px[1] *= gain;
                px[2] *= gain;

                // Subtle OkLab micro-chroma & aerial coolness separation on far background
                if amt > 0.08 && s < -0.15 {
                    let far = (-s - 0.15).clamp(0.0, 0.85) * amt;
                    let mut lab = linear_srgb_to_oklab(*px);
                    lab[1] *= 1.0 - 0.07 * far;
                    lab[2] = lab[2] * (1.0 - 0.05 * far) - 0.005 * far * lab[0];
                    *px = oklab_to_linear_srgb(lab);
                }
            }
            Ok(())
        })?;

    Ok(())
}

/// Fast 2-pass separable **normalized premultiplied bokeh convolution** (`blur(color * w) / blur(w)`):
/// Foreground subject pixels receive `bg_w ≈ 0.0`, so sharp white clothes or dark hair NEVER bleed
/// bright/dark halos outward into blurred background bokeh! Specular highlight bloom is gated to
/// authentic background pixels (`bg_w > 0.35`) so foreground highlights never halo into the background.
fn build_normalized_bokeh_level(
    src_bgra: &[u8],
    bg_weights: &[f32],
    w: usize,
    h: usize,
    radius: usize,
) -> Vec<[f32; 3]> {
    let n = w * h;
    // Pack `[R * bloom * w, G * bloom * w, B * bloom * w, w]`
    let mut cur = vec![[0.0f32; 4]; n];
    cur.par_chunks_mut(w)
        .zip(src_bgra.par_chunks(w * 4))
        .zip(bg_weights.par_chunks(w))
        .for_each(|((row_out, row_in), row_w)| {
            for ((dst, px), &bw) in row_out
                .iter_mut()
                .zip(row_in.as_chunks::<4>().0.iter())
                .zip(row_w.iter())
            {
                let r = px[2] as f32 / 255.0;
                let g = px[1] as f32 / 255.0;
                let b = px[0] as f32 / 255.0;
                let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let bloom = if lum > 0.78 && bw > 0.35 {
                    let bg_gate = smoothstep(0.35, 0.75, bw);
                    1.0 + ((lum - 0.78) / 0.22).powi(2) * 0.22 * bg_gate
                } else {
                    1.0
                };
                let w_eff = bw.clamp(0.0, 1.0);
                *dst = [r * bloom * w_eff, g * bloom * w_eff, b * bloom * w_eff, w_eff];
            }
        });

    if radius == 0 {
        return cur
            .into_par_iter()
            .zip(src_bgra.par_chunks(4))
            .map(|(c, px)| {
                if c[3] > 1e-4 {
                    let inv = 1.0 / c[3];
                    [c[0] * inv, c[1] * inv, c[2] * inv]
                } else {
                    [px[2] as f32 / 255.0, px[1] as f32 / 255.0, px[0] as f32 / 255.0]
                }
            })
            .collect();
    }

    let mut tmp = vec![[0.0f32; 4]; n];
    for _pass in 0..2 {
        // Horizontal sliding-window O(1)/pixel pass across all 4 premultiplied channels
        tmp.par_chunks_mut(w)
            .zip(cur.par_chunks(w))
            .for_each(|(out_row, in_row)| {
                let win = (2 * radius + 1) as f32;
                let inv = 1.0 / win;
                let mut acc = [0.0f32; 4];
                for dx in -(radius as isize)..=(radius as isize) {
                    let sx = dx.clamp(0, (w - 1) as isize) as usize;
                    let p = in_row[sx];
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    acc[3] += p[3];
                }
                for (x, out_slot) in out_row.iter_mut().enumerate().take(w) {
                    *out_slot = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
                    let add_x = (x + radius + 1).min(w - 1);
                    let sub_x = x.saturating_sub(radius);
                    let pa = in_row[add_x];
                    let ps = in_row[sub_x];
                    acc[0] += pa[0] - ps[0];
                    acc[1] += pa[1] - ps[1];
                    acc[2] += pa[2] - ps[2];
                    acc[3] += pa[3] - ps[3];
                }
            });

        // Vertical sliding-window O(1)/pixel pass (parallel per column strip)
        let strip = 64usize;
        let num_strips = w.div_ceil(strip);
        let tmp_ref = &tmp;
        let mut vert_cols: Vec<Vec<[f32; 4]>> = (0..num_strips)
            .into_par_iter()
            .map(|si| {
                let x0 = si * strip;
                let x1 = (x0 + strip).min(w);
                let cw = x1 - x0;
                let mut block = vec![[0.0f32; 4]; h * cw];
                let win = (2 * radius + 1) as f32;
                let inv = 1.0 / win;
                let mut acc = vec![[0.0f32; 4]; cw];
                for dy in -(radius as isize)..=(radius as isize) {
                    let sy = dy.clamp(0, (h - 1) as isize) as usize;
                    let row = &tmp_ref[sy * w + x0..sy * w + x1];
                    for (a, p) in acc.iter_mut().zip(row.iter()) {
                        a[0] += p[0];
                        a[1] += p[1];
                        a[2] += p[2];
                        a[3] += p[3];
                    }
                }
                for y in 0..h {
                    let out_row = &mut block[y * cw..(y + 1) * cw];
                    for (dst, a) in out_row.iter_mut().zip(acc.iter()) {
                        *dst = [a[0] * inv, a[1] * inv, a[2] * inv, a[3] * inv];
                    }
                    let add_y = (y + radius + 1).min(h - 1);
                    let sub_y = y.saturating_sub(radius);
                    let row_a = &tmp_ref[add_y * w + x0..add_y * w + x1];
                    let row_s = &tmp_ref[sub_y * w + x0..sub_y * w + x1];
                    for ((a, pa), ps) in acc.iter_mut().zip(row_a.iter()).zip(row_s.iter()) {
                        a[0] += pa[0] - ps[0];
                        a[1] += pa[1] - ps[1];
                        a[2] += pa[2] - ps[2];
                        a[3] += pa[3] - ps[3];
                    }
                }
                block
            })
            .collect();

        cur.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
            for (si, block) in vert_cols.iter().enumerate() {
                let x0 = si * strip;
                let x1 = (x0 + strip).min(w);
                let cw = x1 - x0;
                out_row[x0..x1].copy_from_slice(&block[y * cw..(y + 1) * cw]);
            }
        });
        vert_cols.clear();
    }

    // Normalize premultiplied bokeh back to RGB, safely falling back to source only where
    // zero background weight exists inside deep interior of foreground.
    let mut out = vec![[0.0f32; 3]; n];
    out.par_chunks_mut(w)
        .zip(cur.par_chunks(w))
        .zip(src_bgra.par_chunks(w * 4))
        .for_each(|((out_row, cur_row), src_row)| {
            for ((dst, c), px) in out_row
                .iter_mut()
                .zip(cur_row.iter())
                .zip(src_row.as_chunks::<4>().0.iter())
            {
                if c[3] > 1e-4 {
                    let inv = 1.0 / c[3];
                    *dst = [c[0] * inv, c[1] * inv, c[2] * inv];
                } else {
                    *dst = [
                        px[2] as f32 / 255.0,
                        px[1] as f32 / 255.0,
                        px[0] as f32 / 255.0,
                    ];
                }
            }
        });
    out
}

/// Fast 2× box downsample of a BGRA8 image + background weight mask for half-res deep bokeh levels
/// (4× less RAM & ~3.2× faster while strictly preserving premultiplied foreground exclusion!).
fn downsample_bgra_and_weights_half(
    src: &[u8],
    bg_w: &[f32],
    w: usize,
    h: usize,
) -> (Vec<u8>, Vec<f32>, usize, usize) {
    let hw = (w / 2).max(1);
    let hh = (h / 2).max(1);
    let mut dst = vec![0u8; hw * hh * 4];
    let mut dst_w = vec![0.0f32; hw * hh];
    dst.par_chunks_mut(hw * 4)
        .zip(dst_w.par_chunks_mut(hw))
        .enumerate()
        .for_each(|(y, (out_row, out_w_row))| {
            let y0 = (y * 2).min(h - 1);
            let y1 = (y0 + 1).min(h - 1);
            let r0 = &src[y0 * w * 4..(y0 + 1) * w * 4];
            let r1 = &src[y1 * w * 4..(y1 + 1) * w * 4];
            let w0 = &bg_w[y0 * w..(y0 + 1) * w];
            let w1 = &bg_w[y1 * w..(y1 + 1) * w];
            for (x, (px, w_slot)) in out_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(out_w_row.iter_mut())
                .enumerate()
            {
                let x0 = (x * 2).min(w - 1);
                let x1 = (x0 + 1).min(w - 1);
                let o0 = x0 * 4;
                let o1 = x1 * 4;
                // Weight-aware color downsample so foreground edge pixels never contaminate half-res bg!
                let ws = [w0[x0], w0[x1], w1[x0], w1[x1]];
                let w_sum = ws[0] + ws[1] + ws[2] + ws[3];
                *w_slot = w_sum * 0.25;
                if w_sum > 1e-4 {
                    let inv = 1.0 / w_sum;
                    for c in 0..3 {
                        let v = (r0[o0 + c] as f32 * ws[0]
                            + r0[o1 + c] as f32 * ws[1]
                            + r1[o0 + c] as f32 * ws[2]
                            + r1[o1 + c] as f32 * ws[3])
                            * inv;
                        px[c] = (v + 0.5).clamp(0.0, 255.0) as u8;
                    }
                    px[3] = r0[o0 + 3];
                } else {
                    for c in 0..4 {
                        let s = r0[o0 + c] as u16
                            + r0[o1 + c] as u16
                            + r1[o0 + c] as u16
                            + r1[o1 + c] as u16;
                        px[c] = ((s + 2) >> 2) as u8;
                    }
                }
            }
        });
    (dst, dst_w, hw, hh)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BokehMaskCacheKey {
    mask_version: u32,
    source_id: u64,
    width: u32,
    height: u32,
    depth_sig: u64,
    matte_sig: u64,
    focus_q: i16,
    blur_q: u16,
    natural_edge: bool,
    quality: RenderQuality,
}

struct CachedBokehMaps {
    fg_alpha: Vec<f32>,
    coc_map: Vec<f32>,
    bg_weights: Vec<f32>,
}

type BokehCacheMap = Mutex<VecDeque<(BokehMaskCacheKey, Arc<CachedBokehMaps>)>>;

fn bokeh_mask_cache() -> &'static BokehCacheMap {
    static CACHE: OnceLock<BokehCacheMap> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(4)))
}

fn fast_f32_slice_sig(slice: &[f32], extra: u64) -> u64 {
    let mut h = extra ^ ((slice.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let step = (slice.len() / 64).max(1);
    let mut i = 0;
    while i < slice.len() {
        h = h.rotate_left(13).wrapping_add(slice[i].to_bits() as u64);
        i += step;
    }
    h
}

/// Detects foreground/background depth inversion by comparing average depth inside confident
/// foreground matte (`a > 0.72`) vs confident background (`a < 0.12`).
fn detect_depth_inversion(depth: &DepthField, matte: &SubjectMatte) -> bool {
    let mw = matte.width as usize;
    let mh = matte.height as usize;
    if mw < 4 || mh < 4 {
        return false;
    }
    let step_x = (mw / 48).max(1);
    let step_y = (mh / 48).max(1);
    let inv_w = 1.0 / (mw - 1) as f32;
    let inv_h = 1.0 / (mh - 1) as f32;
    let mut fg_sum = 0.0f32;
    let mut fg_cnt = 0.0f32;
    let mut bg_sum = 0.0f32;
    let mut bg_cnt = 0.0f32;
    for y in (0..mh).step_by(step_y) {
        let v = y as f32 * inv_h;
        for x in (0..mw).step_by(step_x) {
            let a = matte.alpha[y * mw + x];
            let d = depth.sample(x as f32 * inv_w, v);
            if a > 0.72 {
                fg_sum += d;
                fg_cnt += 1.0;
            } else if a < 0.12 {
                bg_sum += d;
                bg_cnt += 1.0;
            }
        }
    }
    fg_cnt >= 16.0 && bg_cnt >= 16.0 && (fg_sum / fg_cnt) + 0.08 < (bg_sum / bg_cnt)
}

#[allow(clippy::too_many_arguments)]
fn build_or_get_bokeh_maps(
    pixels: &[u8],
    width: u32,
    height: u32,
    blur_strength: f32,
    focus_pos: f32,
    natural_edge: bool,
    source_id: u64,
    depth: &DepthField,
    matte: Option<&SubjectMatte>,
    quality: RenderQuality,
) -> Arc<CachedBokehMaps> {
    let depth_sig = fast_f32_slice_sig(
        &depth.depth,
        (depth.auto_focus_depth.to_bits() as u64)
            ^ ((depth.depth_contrast.to_bits() as u64) << 16),
    );
    let matte_sig = matte.map_or(0, |m| {
        fast_f32_slice_sig(&m.alpha, u64::from(m.is_modnet_hair_grade))
    });
    let cache_key = BokehMaskCacheKey {
        mask_version: BOKEH_MASK_VERSION,
        source_id,
        width,
        height,
        depth_sig,
        matte_sig,
        focus_q: (focus_pos * 1000.0).round() as i16,
        blur_q: (blur_strength * 10.0).round() as u16,
        natural_edge,
        quality,
    };

    if source_id != 0
        && let Some((_, cached)) = bokeh_mask_cache()
            .lock()
            .iter()
            .find(|(k, _)| *k == cache_key)
    {
        return Arc::clone(cached);
    }

    let w = width as usize;
    let h = height as usize;
    let n = w * h;
    let inv_w = 1.0 / (w - 1) as f32;
    let inv_h = 1.0 / (h - 1) as f32;
    let strength = (blur_strength / 100.0).clamp(0.0, 1.0);
    let auto_mode = focus_pos < 0.0;
    let inverted = auto_mode && matte.is_some_and(|sm| detect_depth_inversion(depth, sm));
    let raw_target_focus = if auto_mode {
        depth.auto_focus_depth
    } else {
        focus_pos.clamp(0.0, 1.0)
    };
    let target_focus = if inverted {
        1.0 - raw_target_focus
    } else {
        raw_target_focus
    };

    // 1. Full-resolution perceptual luma guide + upsampled depth map
    let mut guide_luma = vec![0.0f32; n];
    let mut depth_up = vec![0.0f32; n];
    guide_luma
        .par_chunks_mut(w)
        .zip(depth_up.par_chunks_mut(w))
        .zip(pixels.par_chunks(w * 4))
        .enumerate()
        .for_each(|(y, ((g_row, d_row), px_row))| {
            let v = y as f32 * inv_h;
            for (x, ((g_slot, d_slot), px)) in g_row
                .iter_mut()
                .zip(d_row.iter_mut())
                .zip(px_row.as_chunks::<4>().0.iter())
                .enumerate()
            {
                *g_slot = (0.2126 * px[2] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[0] as f32)
                    / 255.0;
                let d = depth.sample(x as f32 * inv_w, v);
                *d_slot = if inverted { 1.0 - d } else { d };
            }
        });

    let long_edge = w.max(h) as f32;
    let guide_r = (long_edge * 0.008).clamp(4.0, 18.0) as usize;
    let subsample = if w.max(h) > 1600 { 2 } else { 1 };

    // 2. Full-resolution edge-guided depth refinement (snaps 518px depth boundaries to real edges)
    let depth_refined = fast_guided_filter(&guide_luma, &depth_up, w, h, guide_r, 0.006, subsample);

    let dof_half = if natural_edge {
        0.14 - strength * 0.03
    } else {
        0.10 - strength * 0.03
    };
    let coc_ramp = if natural_edge { 0.40 } else { 0.30 };
    let global_conf = smoothstep(0.08, 0.28, depth.depth_contrast);

    // 3. Fuse depth + subject matte into raw soft foreground opacity & per-pixel confidence
    let mut fg_raw = vec![0.0f32; n];
    let mut local_conf = vec![1.0f32; n];
    fg_raw
        .par_chunks_mut(w)
        .zip(local_conf.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (fg_row, conf_row))| {
            let v = y as f32 * inv_h;
            let row_off = y * w;
            for (x, (fg_slot, c_slot)) in fg_row.iter_mut().zip(conf_row.iter_mut()).enumerate() {
                let d = depth_refined[row_off + x].clamp(0.0, 1.0);
                let dist = (d - target_focus).abs();
                if auto_mode
                    && let Some(sm) = matte
                {
                    let u = x as f32 * inv_w;
                    let a = sm.sample(u, v).clamp(0.0, 1.0);
                    let near_focus = 1.0 - smoothstep(0.14, 0.38, dist);
                    if sm.is_modnet_hair_grade {
                        // Trust MODNet hair/clothing silhouette while gating far-background false hits
                        let far_gate = smoothstep(target_focus - 0.50, target_focus - 0.16, d);
                        *fg_slot = (a * (0.28 + 0.72 * far_gate)).clamp(0.0, 1.0);
                        // Bright background objects or disagreement zones -> conservative local confidence
                        let bg_disagree = a < 0.10 && d > target_focus + 0.20;
                        let fg_disagree = a > 0.80 && d < target_focus - 0.38;
                        if bg_disagree || fg_disagree {
                            *c_slot = if natural_edge { 0.52 } else { 0.65 };
                        }
                    } else {
                        *fg_slot = (a * 0.55 + near_focus * 0.45).clamp(0.0, 1.0);
                    }
                } else {
                    // Manual focus plane (near/mid/far): keep in-focus slab protected while allowing
                    // closer out-of-focus foreground objects to blur naturally over sharp backgrounds.
                    *fg_slot = 1.0 - smoothstep(dof_half, dof_half + 0.16, dist);
                }
            }
        });

    // 4. Full-resolution guided refinement of foreground soft matte (eliminates jagged hair/sleeves!)
    let matte_eps = if natural_edge { 0.0018 } else { 0.0028 };
    let mut fg_alpha =
        fast_guided_filter(&guide_luma, &fg_raw, w, h, guide_r, matte_eps, subsample);
    for a in &mut fg_alpha {
        *a = a.clamp(0.0, 1.0);
    }

    // 5. Continuous optical Circle-of-Confusion + premultiplied foreground exclusion weights
    let mut coc_map = vec![0.0f32; n];
    let mut bg_weights = vec![0.0f32; n];
    let has_hair_matte = auto_mode && matte.is_some_and(|sm| sm.is_modnet_hair_grade);
    let base_conf = if has_hair_matte {
        0.55 + 0.45 * global_conf
    } else if depth.depth_contrast < 0.08 {
        // Low-contrast/ambiguous depth map conservative fallback
        0.22
    } else {
        0.35 + 0.65 * global_conf
    };

    coc_map
        .par_chunks_mut(w)
        .zip(bg_weights.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (coc_row, bw_row))| {
            let off = y * w;
            for (x, (coc_slot, bw_slot)) in coc_row.iter_mut().zip(bw_row.iter_mut()).enumerate() {
                let idx = off + x;
                let d = depth_refined[idx].clamp(0.0, 1.0);
                let fg = fg_alpha[idx];
                let dist = (d - target_focus).abs();
                let mut coc = smoothstep(dof_half, dof_half + coc_ramp, dist);
                // Smoothly ensure hair-matte background behind subject still receives optical blur
                // even when low-res depth slightly bleeds into the near silhouette.
                if has_hair_matte && fg < 0.25 && coc < 0.28 {
                    let bg_boost = (1.0 - fg / 0.25) * 0.28 * global_conf;
                    coc = coc.max(bg_boost);
                }
                *coc_slot = (coc * base_conf * local_conf[idx]).clamp(0.0, 1.0);
                // Strict foreground exclusion from background bokeh convolution (zero white/dark halo!)
                *bw_slot = (1.0 - fg).clamp(0.0, 1.0).powf(1.6);
            }
        });

    let maps = Arc::new(CachedBokehMaps {
        fg_alpha,
        coc_map,
        bg_weights,
    });

    if source_id != 0 {
        let mut cache = bokeh_mask_cache().lock();
        if cache.len() >= 4 {
            cache.pop_front();
        }
        cache.push_back((cache_key, Arc::clone(&maps)));
    }
    maps
}

#[inline]
fn sample_rgb_half_bilinear(buf: &[[f32; 3]], hw: usize, hh: usize, u: f32, v: f32) -> [f32; 3] {
    let x = (u * (hw - 1) as f32).clamp(0.0, (hw - 1) as f32);
    let y = (v * (hh - 1) as f32).clamp(0.0, (hh - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(hw - 1);
    let y1 = (y0 + 1).min(hh - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;
    let p00 = buf[y0 * hw + x0];
    let p10 = buf[y0 * hw + x1];
    let p01 = buf[y1 * hw + x0];
    let p11 = buf[y1 * hw + x1];
    [
        (p00[0] + (p10[0] - p00[0]) * tx) * (1.0 - ty) + (p01[0] + (p11[0] - p01[0]) * tx) * ty,
        (p00[1] + (p10[1] - p00[1]) * tx) * (1.0 - ty) + (p01[1] + (p11[1] - p01[1]) * tx) * ty,
        (p00[2] + (p10[2] - p00[2]) * tx) * (1.0 - ty) + (p01[2] + (p11[2] - p01[2]) * tx) * ty,
    ]
}

/// Applies **Optical 3D Depth-of-Field Lens Blur (`光学虚化`, `0..100`)** onto BGRA8 pixels
/// using default Natural Edge mode (backward-compatible entrypoint).
#[allow(clippy::too_many_arguments)]
pub fn apply_depth_lens_blur_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    blur_strength: f32,
    focus_pos: f32,
    depth: &DepthField,
    matte: Option<&SubjectMatte>,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    apply_depth_lens_blur_bgra_with_options(
        pixels,
        width,
        height,
        blur_strength,
        focus_pos,
        true,
        0,
        depth,
        matte,
        quality,
        cancel,
    )
}

/// Cinema-grade Optical 3D Depth-of-Field Lens Blur with:
/// - Full-resolution guided-filter matte & depth edge refinement (hair/sleeve/finger fidelity)
/// - Depth inversion guard & per-pixel confidence attenuation
/// - Normalized premultiplied background-only bokeh convolution (eliminates white/dark halos)
/// - Semi-transparent edge color decontamination & soft foreground-over-background compositing
/// - Cached soft masks keyed by `(source_id, depth, matte, focus, natural_edge, quality)`
#[allow(clippy::too_many_arguments)]
pub fn apply_depth_lens_blur_bgra_with_options(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    blur_strength: f32,
    focus_pos: f32,
    natural_edge: bool,
    source_id: u64,
    depth: &DepthField,
    matte: Option<&SubjectMatte>,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let strength = (blur_strength / 100.0).clamp(0.0, 1.0);
    if strength < 1e-3 {
        return Ok(());
    }
    let w = width as usize;
    let h = height as usize;
    if w < 4 || h < 4 || pixels.len() != w * h * 4 {
        return Ok(());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let maps = build_or_get_bokeh_maps(
        pixels,
        width,
        height,
        blur_strength,
        focus_pos,
        natural_edge,
        source_id,
        depth,
        matte,
        quality,
    );

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    // Scale blur radius proportionally to image resolution so Preview & Full Export match 1:1!
    // "Strong Bokeh" increases blur aperture radius without loosening foreground halo exclusion.
    let long_edge = w.max(h) as f32;
    let mode_mul = if natural_edge { 1.0 } else { 1.26 };
    let max_cap = if quality == RenderQuality::Full { 108.0 } else { 48.0 };
    let base_max_r = (long_edge * 0.022 * strength * mode_mul).clamp(2.0, max_cap);
    let r1 = (base_max_r * 0.20).round().max(1.0) as usize;
    let r2 = (base_max_r * 0.44).round().max(2.0) as usize;
    let r3 = (base_max_r * 0.72).round().max(3.0) as usize;
    let r4 = base_max_r.round().max(4.0) as usize;

    // Build 4 progressive normalized background-only bokeh strata in parallel
    let src_copy = pixels.to_vec();
    let (half_bgra, half_bw, hw, hh) =
        downsample_bgra_and_weights_half(&src_copy, &maps.bg_weights, w, h);
    let hr2 = (r2 / 2).max(1);
    let hr3 = (r3 / 2).max(2);
    let hr4 = (r4 / 2).max(2);

    let (lvl1, (lvl2, (lvl3, lvl4))) = rayon::join(
        || build_normalized_bokeh_level(&src_copy, &maps.bg_weights, w, h, r1),
        || {
            rayon::join(
                || build_normalized_bokeh_level(&half_bgra, &half_bw, hw, hh, hr2),
                || {
                    rayon::join(
                        || build_normalized_bokeh_level(&half_bgra, &half_bw, hw, hh, hr3),
                        || build_normalized_bokeh_level(&half_bgra, &half_bw, hw, hh, hr4),
                    )
                },
            )
        },
    );

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let inv_w = 1.0 / (w - 1) as f32;
    let inv_h = 1.0 / (h - 1) as f32;

    // Soft foreground-over-background compositing with edge color decontamination & smooth CoC
    pixels
        .par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let off = y * w;
            let v = y as f32 * inv_h;
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let idx = off + x;
                let fg_a = maps.fg_alpha[idx];
                if fg_a >= 0.995 {
                    continue;
                }
                let coc = maps.coc_map[idx];
                if coc < 0.012 && fg_a >= 0.5 {
                    continue;
                }

                let orig = [
                    px[2] as f32 / 255.0,
                    px[1] as f32 / 255.0,
                    px[0] as f32 / 255.0,
                ];
                let u = x as f32 * inv_w;
                let s = coc * 4.0;
                let (c0, c1, t) = if s < 1.0 {
                    (orig, lvl1[idx], s)
                } else if s < 2.0 {
                    (
                        lvl1[idx],
                        sample_rgb_half_bilinear(&lvl2, hw, hh, u, v),
                        s - 1.0,
                    )
                } else if s < 3.0 {
                    (
                        sample_rgb_half_bilinear(&lvl2, hw, hh, u, v),
                        sample_rgb_half_bilinear(&lvl3, hw, hh, u, v),
                        s - 2.0,
                    )
                } else {
                    (
                        sample_rgb_half_bilinear(&lvl3, hw, hh, u, v),
                        sample_rgb_half_bilinear(&lvl4, hw, hh, u, v),
                        (s - 3.0).clamp(0.0, 1.0),
                    )
                };

                let soft_clamp = |val: f32| {
                    if val > 0.92 {
                        0.92 + 0.08 * ((val - 0.92) / (0.08 + (val - 0.92)))
                    } else {
                        val
                    }
                    .clamp(0.0, 1.0)
                };
                let bg = [
                    soft_clamp(c0[0] + (c1[0] - c0[0]) * t),
                    soft_clamp(c0[1] + (c1[1] - c0[1]) * t),
                    soft_clamp(c0[2] + (c1[2] - c0[2]) * t),
                ];

                let out = if fg_a <= 0.005 {
                    bg
                } else {
                    // Edge color decontamination on semi-transparent hair / clothing boundary pixels
                    let b_est = sample_rgb_half_bilinear(&lvl2, hw, hh, u, v);
                    let decontam_k = 0.42 * (1.0 - fg_a);
                    let denom = (fg_a + (1.0 - fg_a) * (1.0 - decontam_k)).max(0.28);
                    let fg_r =
                        ((orig[0] - (1.0 - fg_a) * decontam_k * b_est[0]) / denom).clamp(0.0, 1.0);
                    let fg_g =
                        ((orig[1] - (1.0 - fg_a) * decontam_k * b_est[1]) / denom).clamp(0.0, 1.0);
                    let fg_b =
                        ((orig[2] - (1.0 - fg_a) * decontam_k * b_est[2]) / denom).clamp(0.0, 1.0);
                    [
                        fg_a * fg_r + (1.0 - fg_a) * bg[0],
                        fg_a * fg_g + (1.0 - fg_a) * bg[1],
                        fg_a * fg_b + (1.0 - fg_a) * bg[2],
                    ]
                };

                px[2] = (out[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                px[1] = (out[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                px[0] = (out[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });

    Ok(())
}
