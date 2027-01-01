//! Single-image pseudo-multi-exposure Mertens multi-scale pyramid fusion.
//! Zero cost when `local_tone_fusion == 0.0`; delivers halo-free backlit/HDR recovery
//! when enabled by `auto_adjust` or manual slider.

use rayon::prelude::*;

use crate::color::{linear_to_srgb_f32, luma_rec709, srgb_u8_to_linear};
use crate::{AdjustError, CancelToken, RenderQuality};

fn downsample_plane(src: &[f32], w: usize, h: usize) -> (Vec<f32>, usize, usize) {
    let dw = w.div_ceil(2);
    let dh = h.div_ceil(2);
    // Separable 5-tap [1, 4, 6, 4, 1]/16 horizontal pass at full height
    let mut tmp = vec![0.0f32; dw * h];
    tmp.par_chunks_mut(dw).enumerate().for_each(|(y, out_row)| {
        let row = &src[y * w..(y + 1) * w];
        let last = (w - 1) as isize;
        for (dx, slot) in out_row.iter_mut().enumerate() {
            let cx = (dx * 2) as isize;
            let s0 = row[(cx - 2).clamp(0, last) as usize];
            let s1 = row[(cx - 1).clamp(0, last) as usize];
            let s2 = row[cx.clamp(0, last) as usize];
            let s3 = row[(cx + 1).clamp(0, last) as usize];
            let s4 = row[(cx + 2).clamp(0, last) as usize];
            *slot = (s0 + 4.0 * s1 + 6.0 * s2 + 4.0 * s3 + s4) * (1.0 / 16.0);
        }
    });

    let mut dst = vec![0.0f32; dw * dh];
    let last_y = (h - 1) as isize;
    dst.par_chunks_mut(dw).enumerate().for_each(|(dy, out_row)| {
        let cy = (dy * 2) as isize;
        let y0 = (cy - 2).clamp(0, last_y) as usize;
        let y1 = (cy - 1).clamp(0, last_y) as usize;
        let y2 = cy.clamp(0, last_y) as usize;
        let y3 = (cy + 1).clamp(0, last_y) as usize;
        let y4 = (cy + 2).clamp(0, last_y) as usize;
        for (dx, slot) in out_row.iter_mut().enumerate() {
            *slot = (tmp[y0 * dw + dx]
                + 4.0 * tmp[y1 * dw + dx]
                + 6.0 * tmp[y2 * dw + dx]
                + 4.0 * tmp[y3 * dw + dx]
                + tmp[y4 * dw + dx])
                * (1.0 / 16.0);
        }
    });
    (dst, dw, dh)
}

fn upsample_plane(src: &[f32], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<f32> {
    let mut dst = vec![0.0f32; tw * th];
    let sx_scale = if tw > 1 { (sw - 1) as f32 / (tw - 1) as f32 } else { 0.0 };
    let sy_scale = if th > 1 { (sh - 1) as f32 / (th - 1) as f32 } else { 0.0 };

    dst.par_chunks_mut(tw).enumerate().for_each(|(y, out_row)| {
        let fy = y as f32 * sy_scale;
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = fy - y0 as f32;
        let r0 = &src[y0 * sw..(y0 + 1) * sw];
        let r1 = &src[y1 * sw..(y1 + 1) * sw];
        for (x, slot) in out_row.iter_mut().enumerate() {
            let fx = x as f32 * sx_scale;
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = fx - x0 as f32;
            let top = r0[x0] + (r0[x1] - r0[x0]) * tx;
            let bot = r1[x0] + (r1[x1] - r1[x0]) * tx;
            *slot = top + (bot - top) * ty;
        }
    });
    dst
}

fn build_gaussian_pyramid(
    base: Vec<f32>,
    w: usize,
    h: usize,
    levels: usize,
) -> Vec<(Vec<f32>, usize, usize)> {
    let mut pyr = Vec::with_capacity(levels);
    pyr.push((base, w, h));
    for _ in 1..levels {
        let (prev, pw, ph) = pyr.last().unwrap();
        if *pw <= 4 || *ph <= 4 {
            break;
        }
        pyr.push(downsample_plane(prev, *pw, *ph));
    }
    pyr
}

fn build_laplacian_pyramid(
    base: Vec<f32>,
    w: usize,
    h: usize,
    levels: usize,
) -> Vec<(Vec<f32>, usize, usize)> {
    let gauss = build_gaussian_pyramid(base, w, h, levels);
    let actual_levels = gauss.len();
    let mut lap = Vec::with_capacity(actual_levels);
    for l in 0..actual_levels - 1 {
        let (ref curr, cw, ch) = gauss[l];
        let (ref next, nw, nh) = gauss[l + 1];
        let up = upsample_plane(next, nw, nh, cw, ch);
        let diff: Vec<f32> = curr.par_iter().zip(up.par_iter()).map(|(a, b)| a - b).collect();
        lap.push((diff, cw, ch));
    }
    lap.push(gauss.into_iter().last().unwrap());
    lap
}

fn collapse_laplacian(lap: Vec<(Vec<f32>, usize, usize)>) -> Vec<f32> {
    let mut iter = lap.into_iter().rev();
    let (mut acc, mut cw, mut ch) = iter.next().unwrap();
    for (detail, tw, th) in iter {
        let up = upsample_plane(&acc, cw, ch, tw, th);
        acc = up.par_iter().zip(detail.par_iter()).map(|(u, d)| u + d).collect();
        cw = tw;
        ch = th;
    }
    acc
}

fn mertens_weights(r: &[f32], g: &[f32], b: &[f32], w: usize, h: usize) -> Vec<f32> {
    let n = w * h;
    let mut luma = vec![0.0f32; n];
    for i in 0..n {
        luma[i] = luma_rec709(r[i], g[i], b[i]);
    }
    let mut weights = vec![0.0f32; n];
    weights.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for (x, slot) in out_row.iter_mut().enumerate() {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let idx = y * w + x;
            let yc = luma[idx];
            let lap = (4.0 * yc
                - luma[ym * w + x]
                - luma[yp * w + x]
                - luma[y * w + xm]
                - luma[y * w + xp])
                .abs();
            let contrast = (lap + 0.025).powf(0.55);

            let mean = (r[idx] + g[idx] + b[idx]) * (1.0 / 3.0);
            let sat = (((r[idx] - mean).powi(2)
                + (g[idx] - mean).powi(2)
                + (b[idx] - mean).powi(2))
                * (1.0 / 3.0))
                .sqrt()
                + 0.06;

            let well = (-(yc - 0.5).powi(2) / (2.0 * 0.19 * 0.19)).exp();
            *slot = (contrast * sat.powf(0.25) * well).max(1e-6);
        }
    });
    weights
}

/// Applies Mertens single-image pseudo-multi-exposure fusion blended by `strength` (`0.0..=1.0`).
/// Preserves alpha untouched.
pub fn apply_local_tone_fusion(
    bgra: &mut [u8],
    width: u32,
    height: u32,
    strength: f32,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<(), AdjustError> {
    let strength = strength.clamp(0.0, 1.0);
    if strength < 1e-4 {
        return Ok(());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let w = width as usize;
    let h = height as usize;
    let n = w * h;

    // Synthesize 3 bracketed exposures: under (-1.85 EV), neutral (0 EV), over (+2.6 EV)
    // matching real HDR exposure bracketing so deep backlit shadows land near midgray.
    const GAINS: [f32; 3] = [0.28, 1.0, 6.2];
    let mut exp_r = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    let mut exp_g = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    let mut exp_b = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];

    for k in 0..3 {
        let gain = GAINS[k];
        let er = &mut exp_r[k];
        let eg = &mut exp_g[k];
        let eb = &mut exp_b[k];
        er.par_chunks_mut(w)
            .zip(eg.par_chunks_mut(w))
            .zip(eb.par_chunks_mut(w))
            .enumerate()
            .for_each(|(y, ((rr, gg), bb))| {
                let row = &bgra[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let i = x * 4;
                    if k == 1 {
                        bb[x] = row[i] as f32 * (1.0 / 255.0);
                        gg[x] = row[i + 1] as f32 * (1.0 / 255.0);
                        rr[x] = row[i + 2] as f32 * (1.0 / 255.0);
                    } else {
                        let lr = srgb_u8_to_linear(row[i + 2]) * gain;
                        let lg = srgb_u8_to_linear(row[i + 1]) * gain;
                        let lb = srgb_u8_to_linear(row[i]) * gain;
                        // Soft Reinhard shoulder for over-exposed branch so highlights stay smooth
                        let map = |v: f32| -> f32 {
                            if gain > 1.0 && v > 0.72 {
                                let ex = v - 0.72;
                                0.72 + 0.28 * (ex / (0.28 + ex))
                            } else {
                                v
                            }
                        };
                        rr[x] = linear_to_srgb_f32(map(lr));
                        gg[x] = linear_to_srgb_f32(map(lg));
                        bb[x] = linear_to_srgb_f32(map(lb));
                    }
                }
            });
    }

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    // Compute normalized Mertens quality weights
    let mut w0 = mertens_weights(&exp_r[0], &exp_g[0], &exp_b[0], w, h);
    let mut w1 = mertens_weights(&exp_r[1], &exp_g[1], &exp_b[1], w, h);
    let mut w2 = mertens_weights(&exp_r[2], &exp_g[2], &exp_b[2], w, h);

    w0.par_iter_mut()
        .zip(w1.par_iter_mut())
        .zip(w2.par_iter_mut())
        .for_each(|((a, b), c)| {
            let sum = (*a + *b + *c).max(1e-6);
            *a /= sum;
            *b /= sum;
            *c /= sum;
        });

    let levels = match quality {
        RenderQuality::Preview => 4,
        RenderQuality::Full => 5,
    };

    let gw0 = build_gaussian_pyramid(w0, w, h, levels);
    let gw1 = build_gaussian_pyramid(w1, w, h, levels);
    let gw2 = build_gaussian_pyramid(w2, w, h, levels);
    let actual_levels = gw0.len();

    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }

    let fuse_channel = |ch: [Vec<f32>; 3]| -> Vec<f32> {
        let [c0, c1, c2] = ch;
        let l0 = build_laplacian_pyramid(c0, w, h, actual_levels);
        let l1 = build_laplacian_pyramid(c1, w, h, actual_levels);
        let l2 = build_laplacian_pyramid(c2, w, h, actual_levels);

        let mut blended = Vec::with_capacity(actual_levels);
        for lvl in 0..actual_levels {
            let (ref d0, lw, lh) = l0[lvl];
            let d1 = &l1[lvl].0;
            let d2 = &l2[lvl].0;
            let g0 = &gw0[lvl].0;
            let g1 = &gw1[lvl].0;
            let g2 = &gw2[lvl].0;
            let plane: Vec<f32> = (0..d0.len())
                .into_par_iter()
                .map(|i| d0[i] * g0[i] + d1[i] * g1[i] + d2[i] * g2[i])
                .collect();
            blended.push((plane, lw, lh));
        }
        collapse_laplacian(blended)
    };

    let fused_r = fuse_channel(exp_r);
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(AdjustError::Cancelled);
    }
    let fused_g = fuse_channel(exp_g);
    let fused_b = fuse_channel(exp_b);

    let inv_s = 1.0 - strength;
    bgra.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let off = y * w;
        for x in 0..w {
            let idx = off + x;
            let i = x * 4;
            let ob = row[i] as f32 * (1.0 / 255.0);
            let og = row[i + 1] as f32 * (1.0 / 255.0);
            let or = row[i + 2] as f32 * (1.0 / 255.0);

            let nr = (or * inv_s + fused_r[idx].clamp(0.0, 1.0) * strength).clamp(0.0, 1.0);
            let ng = (og * inv_s + fused_g[idx].clamp(0.0, 1.0) * strength).clamp(0.0, 1.0);
            let nb = (ob * inv_s + fused_b[idx].clamp(0.0, 1.0) * strength).clamp(0.0, 1.0);

            row[i] = (nb * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[i + 1] = (ng * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[i + 2] = (nr * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    });

    Ok(())
}
