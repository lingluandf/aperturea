//! Full-image coordinates stay independent of the texture used to paint the viewport.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AnyElement, Context, ObjectFit, RenderImage, img, px};
use lumaview_codec::DecodedFrame;
use lumaview_codec::transform::{apply_transform_bgra, crop_roi_bgra};
use lumaview_core::scanner::ActiveLayer;
use lumaview_core::state::TransformState;

use super::{LumaViewApp, RenderedPhoto, frame_to_render_image};
use crate::interaction::{
    MAX_ZOOM_FACTOR, clamp_pan_offset, compute_button_zoom_step, compute_cursor_zoom_pan,
    compute_double_click_zoom, compute_rubber_band_pan_drag, compute_wheel_zoom_target,
    should_launch_pan_inertia, step_inertial_coast,
};
use crate::motion::{ZOOM_EPSILON, ZoomPanLink};

const DETAIL_ZOOM: f32 = 0.70;
const TILE: u32 = 768;
/// Strictly above GPUI DirectXAtlas's 512px DEDICATED_TEXTURE_THRESHOLD so no edge sliver
/// ever lands in a 0-padding shared atlas (preventing bilinear black border bleeding).
const MIN_TAIL_TILE: u32 = 520;
const MAX_CACHED_TILES: usize = 36;
const MAX_TILES_PER_BATCH: usize = 2;

#[derive(Default)]
pub(super) struct ZoomTiles {
    images: HashMap<Region, (Arc<RenderImage>, u64)>,
    use_tick: u64,
    transform: TransformState,
    generation: u64,
    busy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Region {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

fn oriented_size(w: u32, h: u32, tr: TransformState) -> (u32, u32) {
    if tr.quarter_turns % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Partitions `0..total` into contiguous tile spans of `TILE`, merging any trailing sliver
/// shorter than `MIN_TAIL_TILE` into the previous span so every tile gets a dedicated D3D11
/// texture with hardware `CLAMP` addressing.
fn partition_axis(total: u32) -> Vec<(u32, u32)> {
    if total == 0 {
        return Vec::new();
    }
    if total < TILE + MIN_TAIL_TILE {
        return vec![(0, total)];
    }
    let mut spans = Vec::new();
    let mut start = 0u32;
    while start < total {
        let remaining = total - start;
        if remaining < TILE + MIN_TAIL_TILE {
            spans.push((start, remaining));
            break;
        }
        spans.push((start, TILE));
        start += TILE;
    }
    spans
}

fn visible_regions(
    size: (u32, u32),
    display: (f32, f32),
    pan: (f32, f32),
    canvas: (f32, f32),
) -> Vec<Region> {
    let axis_spans = |n: u32, span: f32, offset: f32, viewport: f32| -> Vec<(u32, u32)> {
        let scale = n as f32 / span.max(1.0);
        let start = (((span - viewport) * 0.5 - offset) * scale)
            .floor()
            .clamp(0.0, n as f32) as u32;
        let end = (((span + viewport) * 0.5 - offset) * scale)
            .ceil()
            .clamp(0.0, n as f32) as u32;
        partition_axis(n)
            .into_iter()
            .filter(|&(s, len)| s < end && s + len > start)
            .collect()
    };
    let xs = axis_spans(size.0, display.0, pan.0, canvas.0);
    let ys = axis_spans(size.1, display.1, pan.1, canvas.1);
    let mut regions = Vec::with_capacity(xs.len() * ys.len());
    for &(y, h) in &ys {
        for &(x, w) in &xs {
            regions.push(Region { x, y, w, h });
        }
    }
    regions
}

/// Snaps a logical coordinate to an exact integer device pixel for the active display DPI.
pub(crate) fn snap_to_device_px(logical: f32, dpi: f32) -> f32 {
    let d = dpi.max(1.0);
    (logical * d).round() / d
}

/// Computes seamless shared-edge logical coordinates `(left, top, width, height)` for a tile.
/// Adjacent tiles share the EXACT same rounded integer device-pixel boundary so GPUI Taffy
/// (`round_half_toward_zero`) and `window.snap_bounds()` produce 0.000px gaps at every DPI.
fn tile_logical_rect(r: Region, sx: f32, sy: f32, dpi: f32) -> (f32, f32, f32, f32) {
    let d = dpi.max(1.0);
    let x0 = (r.x as f32 * sx * d).round();
    let x1 = ((r.x + r.w) as f32 * sx * d).round();
    let y0 = (r.y as f32 * sy * d).round();
    let y1 = ((r.y + r.h) as f32 * sy * d).round();
    (
        x0 / d,
        y0 / d,
        (x1 - x0).max(1.0) / d,
        (y1 - y0).max(1.0) / d,
    )
}

// Undo the display mirror and rotation before cropping. Transform only tile-sized buffers.
fn crop_tile(frame: &DecodedFrame, tr: TransformState, r: Region) -> DecodedFrame {
    let (w, h) = (frame.width, frame.height);
    let (ow, oh) = oriented_size(w, h, tr);
    let x = if tr.flip_h { ow - r.x - r.w } else { r.x };
    let y = if tr.flip_v { oh - r.y - r.h } else { r.y };
    let (sx, sy, sw, sh) = match tr.quarter_turns % 4 {
        1 => (y, h - x - r.w, r.h, r.w),
        2 => (w - x - r.w, h - y - r.h, r.w, r.h),
        3 => (w - y - r.h, x, r.h, r.w),
        _ => (x, y, r.w, r.h),
    };
    let tile = crop_roi_bgra(frame, sx, sy, sw, sh, sw, sh);
    apply_transform_bgra(&tile, tr)
}

impl LumaViewApp {
    fn photo_size(&self, photo: &RenderedPhoto) -> (f32, f32) {
        let p = &photo.display_frame;
        if self.state.compare.is_some() {
            return (p.width.max(1) as f32, p.height.max(1) as f32);
        }
        let (w, h) = oriented_size(p.orig_width, p.orig_height, photo.transform);
        (w.max(1) as f32, h.max(1) as f32)
    }

    pub(crate) fn display_size_for_zoom(&self, photo: &RenderedPhoto, zoom: f32) -> (f32, f32) {
        let (w, h) = self.photo_size(photo);
        // Physical 1:1 pixel mapping matching Windows 11 Photos:
        // zoom = 1.0 (100%) maps 1 image pixel -> 1 physical monitor pixel (1.0 / dpi logical px).
        let inv_dpi = 1.0 / self.display_scale_factor.max(1.0);
        ((w * zoom * inv_dpi).max(1.0), (h * zoom * inv_dpi).max(1.0))
    }

    pub(crate) fn single_photo_layout(&self, photo: &RenderedPhoto) -> ((f32, f32), (f32, f32)) {
        let scale = self.effective_zoom() * self.rotate_pulse.value().clamp(0.85, 1.05);
        let (base_w, base_h) = self.display_size_for_zoom(photo, scale);
        let sx = self.flip_h_anim.value().clamp(0.05, 1.05);
        let sy = self.flip_v_anim.value().clamp(0.05, 1.05);
        let display = ((base_w * sx).max(1.0), (base_h * sy).max(1.0));
        let pan = (self.pan_x.value(), self.pan_y.value());
        (display, pan)
    }

    pub(super) fn accepts_full_res(&self, generation: u64, path: &Path) -> bool {
        !self.zoom_fit_mode
            && self.state.compare.is_none()
            && self
                .full_res_requested_for
                .as_ref()
                .is_some_and(|(g, p)| *g == generation && p == path)
            && self
                .current_photo
                .as_ref()
                .is_some_and(|p| p.generation == generation && p.path == path)
    }

    pub(super) fn retire_zoom_tiles(&mut self) {
        for (_, (image, _)) in self.zoom_tiles.images.drain() {
            self.retired_images.retire(image);
        }
    }

    pub(super) fn release_detail(&mut self) {
        self.full_res_frame = None;
        self.full_res_source_frame = None;
        self.full_res_adjusted_fp = None;
        self.full_res_requested_for = None;
        self.retire_zoom_tiles();
    }

    pub(crate) fn render_zoom_tiles(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let generation = self.state.generation;
        if self
            .state
            .current_path()
            .is_none_or(|path| !self.accepts_full_res(generation, path))
        {
            self.release_detail();
            return Vec::new();
        }
        let (Some(frame), Some(photo)) = (&self.full_res_frame, &self.current_photo) else {
            return Vec::new();
        };
        // While animating from fit or during flip micro-animation, never build a full-image tile grid.
        if self.effective_zoom() < DETAIL_ZOOM
            || self.flip_h_anim.value() < 0.95
            || self.flip_v_anim.value() < 0.95
        {
            return Vec::new();
        }
        let tr = photo.transform;
        let has_alpha = photo.has_alpha;
        let size = oriented_size(frame.width, frame.height, tr);
        let (display, pan) = self.single_photo_layout(photo);
        let regions = visible_regions(size, display, pan, self.canvas_size);
        let dpi = self.display_scale_factor.max(1.0);
        let zoom_animating = !self.is_zoom_settled() || self.slider_dragging;

        let tiles = &mut self.zoom_tiles;
        let unchanged = tiles.generation == generation && tiles.transform == tr;
        if !unchanged {
            tiles.generation = generation;
            tiles.transform = tr;
            for (_, (image, _)) in tiles.images.drain() {
                self.retired_images.retire(image);
            }
        }

        // Touch currently visible cached tiles so LRU preserves recent panning neighborhoods.
        tiles.use_tick = tiles.use_tick.wrapping_add(1);
        let tick = tiles.use_tick;
        for r in &regions {
            if let Some(entry) = tiles.images.get_mut(r) {
                entry.1 = tick;
            }
        }

        // Bounded LRU eviction of off-screen tiles only when exceeding MAX_CACHED_TILES.
        if tiles.images.len() > MAX_CACHED_TILES {
            let mut candidates: Vec<(Region, u64)> = tiles
                .images
                .iter()
                .filter(|(r, _)| !regions.contains(r))
                .map(|(r, (_, t))| (*r, *t))
                .collect();
            candidates.sort_by_key(|(_, t)| *t);
            let excess = tiles.images.len().saturating_sub(MAX_CACHED_TILES);
            for (evict_r, _) in candidates.into_iter().take(excess) {
                if let Some((img_arc, _)) = tiles.images.remove(&evict_r) {
                    self.retired_images.retire(img_arc);
                }
            }
        }

        let mut missing: Vec<Region> = regions
            .iter()
            .copied()
            .filter(|r| !tiles.images.contains_key(r))
            .collect();

        // Pause new background tile uploads during active zoom animation so D3D11 never stalls mid-curve!
        // When settled or panning, upload at most MAX_TILES_PER_BATCH (2) tiles closest to center
        // so every single frame stays locked at 120 FPS with < 3ms upload cost.
        if !missing.is_empty() && !zoom_animating && !tiles.busy {
            let sx_inv = size.0 as f32 / display.0.max(1.0);
            let sy_inv = size.1 as f32 / display.1.max(1.0);
            let center_x = (display.0 * 0.5 - pan.0) * sx_inv;
            let center_y = (display.1 * 0.5 - pan.1) * sy_inv;
            missing.sort_by(|a, b| {
                let da = (a.x as f32 + a.w as f32 * 0.5 - center_x).powi(2)
                    + (a.y as f32 + a.h as f32 * 0.5 - center_y).powi(2);
                let db = (b.x as f32 + b.w as f32 * 0.5 - center_x).powi(2)
                    + (b.y as f32 + b.h as f32 * 0.5 - center_y).powi(2);
                da.total_cmp(&db)
            });
            missing.truncate(MAX_TILES_PER_BATCH);

            tiles.busy = true;
            let source = Arc::clone(frame);
            let job = cx.background_spawn(async move {
                let images = missing
                    .into_iter()
                    .map(|r| (r, frame_to_render_image(&crop_tile(&source, tr, r))))
                    .collect::<Vec<_>>();
                (source, images)
            });
            cx.spawn(async move |this, cx| {
                let (source, images) = job.await;
                let _ = this.update(cx, |app, cx| {
                    app.zoom_tiles.busy = false;
                    if app.state.generation == generation
                        && app
                            .current_photo
                            .as_ref()
                            .is_some_and(|p| p.transform == tr)
                        && app
                            .full_res_frame
                            .as_ref()
                            .is_some_and(|f| Arc::ptr_eq(f, &source))
                    {
                        app.zoom_tiles.use_tick = app.zoom_tiles.use_tick.wrapping_add(1);
                        let t = app.zoom_tiles.use_tick;
                        for (r, img_arc) in images {
                            if let Some((old, _)) = app.zoom_tiles.images.insert(r, (img_arc, t)) {
                                app.retired_images.retire(old);
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        // Transparent PNG/WebP swaps atomically once all visible tiles are ready to avoid
        // alpha double-blending; opaque camera photos render ready tiles progressively over
        // the proxy with ZERO blurry-proxy flicker and ZERO black seam exposure.
        if has_alpha && regions.iter().any(|r| !tiles.images.contains_key(r)) {
            return Vec::new();
        }

        let sx = display.0 / size.0 as f32;
        let sy = display.1 / size.1 as f32;
        regions
            .into_iter()
            .filter_map(|r| {
                let (img_arc, _) = tiles.images.get(&r)?;
                let (left, top, w, h) = tile_logical_rect(r, sx, sy, dpi);
                Some(
                    img(Arc::clone(img_arc))
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(w))
                        .h(px(h))
                        .object_fit(ObjectFit::Fill)
                        .into_any_element(),
                )
            })
            .collect()
    }

    pub(crate) fn zoom_value(&self) -> f32 {
        self.zoom_spring.value().exp().clamp(0.05, MAX_ZOOM_FACTOR)
    }

    pub(crate) fn snap_zoom_to(&mut self, factor: f32) {
        self.zoom_spring
            .snap_to(factor.clamp(0.05, MAX_ZOOM_FACTOR).ln());
        self.zoom_pan_link = None;
    }

    pub(crate) fn is_zoom_settled(&self) -> bool {
        (self.zoom_spring.value() - self.zoom_spring.target()).abs() <= ZOOM_EPSILON
    }

    /// Steps zoom via +/- buttons or keyboard +/- with magnetic Fit-to-Window snap on zoom-out.
    pub fn step_zoom_button(&mut self, zoom_in: bool, cx: &mut Context<Self>) {
        if self.current_photo.is_none() {
            return;
        }
        let fit = self.compute_fit_zoom();
        let old_target = self.target_zoom();
        let min_zoom = (fit * 0.5).clamp(0.05, 0.25);
        let (new_zoom, snap_to_fit) =
            compute_button_zoom_step(old_target, fit, zoom_in, min_zoom, MAX_ZOOM_FACTOR);
        if snap_to_fit {
            self.zoom_to_fit(cx);
        } else {
            self.set_zoom_target(new_zoom, cx);
        }
    }

    /// Zooms smoothly around the current viewport center (used by +/- buttons, keyboard +/-,
    /// ZoomMenu presets, and clicking the bottom zoom slider track), scaling `(pan_x, pan_y)`
    /// in exact geometric lockstep so whatever detail sits at viewport center stays locked.
    pub fn set_zoom_target(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom_target_inner(factor, false, cx);
    }

    /// Smooth glide when clicking a position on the zoom slider track.
    pub fn set_zoom_target_from_slider(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom_target_inner(factor, false, cx);
    }

    /// Immediate 1:1 tracking while actively dragging the zoom slider thumb.
    pub fn set_zoom_target_from_slider_drag(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom_target_inner(factor, true, cx);
    }

    fn set_zoom_target_inner(&mut self, factor: f32, immediate: bool, cx: &mut Context<Self>) {
        let fit = self.compute_fit_zoom();
        let old_visual = self.effective_zoom();
        let old_target = self.target_zoom();
        let min_zoom = (fit * 0.5).clamp(0.05, 0.25);
        let clamped = factor.clamp(min_zoom, MAX_ZOOM_FACTOR);

        let cur_pan = (self.pan_x.value(), self.pan_y.value());
        let target_pan_base = self
            .zoom_pan_link
            .map(|l| l.target_pan)
            .unwrap_or((self.pan_x.target(), self.pan_y.target()));

        // Preserve viewport center anchor when scaling from a panned view.
        let ratio = clamped / old_target.max(0.001);
        let scaled_pan = (target_pan_base.0 * ratio, target_pan_base.1 * ratio);
        let (clamped_x, clamped_y) = self.clamp_pan_for_zoom(scaled_pan, clamped);

        let was_settled_fit = self.zoom_fit_mode && !self.zoom_fit_animating;
        self.zoom_fit_mode = false;
        self.zoom_fit_animating = false;
        self.pan_inertia_active = false;
        self.pan_velocity = (0.0, 0.0);

        if self.config.reduced_motion || immediate {
            self.snap_zoom_to(clamped);
            self.pan_x.snap_to(clamped_x);
            self.pan_y.snap_to(clamped_y);
        } else {
            if was_settled_fit {
                self.zoom_spring.snap_to(old_visual.ln());
            }
            self.zoom_spring.set_target(clamped.ln());
            if (clamped.ln() - old_visual.ln()).abs() > ZOOM_EPSILON {
                self.zoom_pan_link = Some(ZoomPanLink {
                    start_zoom: old_visual,
                    target_zoom: clamped,
                    start_pan: cur_pan,
                    target_pan: (clamped_x, clamped_y),
                });
            } else {
                self.zoom_pan_link = None;
            }
            self.pan_x.set_target(clamped_x);
            self.pan_y.set_target(clamped_y);
        }
        self.maybe_request_full_res_roi(clamped);
        cx.notify();
    }

    /// Reference-grade mouse-wheel & precision-touchpad zoom:
    /// - Accumulates cleanly on `target_zoom()` (rapid wheel spins never swallow ticks)
    /// - Continuous exponential scaling (`1.25^notches`) works smoothly for both discrete
    ///   mouse wheels and high-frequency Windows Precision Touchpads
    /// - Magnetically snaps onto exact Fit-to-Window WITH smooth spring animation
    /// - Locks the exact image pixel under `cursor_in_viewport` with zero anchor drift.
    pub fn handle_wheel_zoom(
        &mut self,
        notches: f32,
        cursor_in_viewport: (f32, f32),
        immediate: bool,
        cx: &mut Context<Self>,
    ) {
        if notches.abs() <= 0.0005 || self.current_photo.is_none() {
            return;
        }
        let fit = self.compute_fit_zoom();
        let old_target = self.target_zoom();
        let min_zoom = (fit * 0.5).clamp(0.05, 0.25);
        let (new_zoom, snap_to_fit) =
            compute_wheel_zoom_target(old_target, fit, notches, min_zoom, MAX_ZOOM_FACTOR);

        if snap_to_fit {
            self.zoom_to_fit_inner(immediate, cx);
            return;
        }

        self.set_zoom_at_cursor_inner(new_zoom, cursor_in_viewport, immediate, cx);
    }

    /// Zooms smoothly anchored to the mouse cursor position inside the viewport.
    pub fn set_zoom_at_cursor(
        &mut self,
        factor: f32,
        cursor_in_viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        self.set_zoom_at_cursor_inner(factor, cursor_in_viewport, false, cx);
    }

    fn set_zoom_at_cursor_inner(
        &mut self,
        factor: f32,
        cursor_in_viewport: (f32, f32),
        immediate: bool,
        cx: &mut Context<Self>,
    ) {
        let fit = self.compute_fit_zoom();
        let old_visual = self.effective_zoom();
        let old_target_zoom = self.target_zoom();
        let min_zoom = (fit * 0.5).clamp(0.05, 0.25);
        let new_zoom = factor.clamp(min_zoom, MAX_ZOOM_FACTOR);
        let (anchor_cx, anchor_cy) = self.zoom_anchor_center(cursor_in_viewport.0);
        let rel = (
            cursor_in_viewport.0 - anchor_cx,
            cursor_in_viewport.1 - anchor_cy,
        );
        let cur_pan = (self.pan_x.value(), self.pan_y.value());
        let target_pan_base = self
            .zoom_pan_link
            .map(|l| l.target_pan)
            .unwrap_or((self.pan_x.target(), self.pan_y.target()));
        // Compute anchor strictly in target space so rapid consecutive wheel notches
        // stay mathematically locked onto the exact pixel under the pointer.
        let (nx, ny) = compute_cursor_zoom_pan(
            target_pan_base,
            rel,
            old_target_zoom,
            new_zoom,
        );
        let (clamped_x, clamped_y) = self.clamp_pan_for_zoom((nx, ny), new_zoom);
        let was_settled_fit = self.zoom_fit_mode && !self.zoom_fit_animating;
        self.zoom_fit_mode = false;
        self.zoom_fit_animating = false;
        self.pan_inertia_active = false;
        self.pan_velocity = (0.0, 0.0);

        if self.config.reduced_motion || immediate {
            self.snap_zoom_to(new_zoom);
            self.pan_x.snap_to(clamped_x);
            self.pan_y.snap_to(clamped_y);
        } else {
            if was_settled_fit {
                self.zoom_spring.snap_to(old_visual.ln());
            }
            self.zoom_spring.set_target(new_zoom.ln());
            if (new_zoom.ln() - old_visual.ln()).abs() > ZOOM_EPSILON {
                self.zoom_pan_link = Some(ZoomPanLink {
                    start_zoom: old_visual,
                    target_zoom: new_zoom,
                    start_pan: cur_pan,
                    target_pan: (clamped_x, clamped_y),
                });
            } else {
                self.zoom_pan_link = None;
            }
            self.pan_x.set_target(clamped_x);
            self.pan_y.set_target(clamped_y);
        }
        self.maybe_request_full_res_roi(new_zoom);
        cx.notify();
    }

    /// Double-click / middle-click focus inspection anchored directly on the clicked point:
    /// zooms large camera photos to crisp 100%, and smaller photos (already near fit 100%)
    /// to 200%–250% so double-click ALWAYS gives an unmistakable, responsive zoom-in.
    pub fn zoom_to_actual_at_cursor(
        &mut self,
        cursor_in_viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let target = compute_double_click_zoom(self.compute_fit_zoom());
        self.set_zoom_at_cursor_inner(target, cursor_in_viewport, false, cx);
    }

    fn zoom_anchor_center(&self, cursor_x: f32) -> (f32, f32) {
        let top_h = if self.is_fullscreen
            && !self.fullscreen_chrome_presence.should_render()
            && !self.has_blocking_overlay()
        {
            0.0
        } else {
            48.0
        };
        if self.state.compare.is_some() {
            let half_w = self.canvas_size.0 * 0.5;
            let cx = if cursor_x < half_w {
                half_w * 0.5
            } else {
                half_w * 1.5
            };
            let cy = top_h + 44.0 + (self.canvas_size.1 - 50.0) * 0.5;
            (cx, cy)
        } else {
            (self.canvas_size.0 * 0.5, top_h + self.canvas_size.1 * 0.5)
        }
    }

    pub(super) fn active_pan_viewport(&self) -> (f32, f32) {
        if self.state.compare.is_some() {
            (
                ((self.canvas_size.0 - 20.0) * 0.5).max(120.0),
                (self.canvas_size.1 - 62.0).max(120.0),
            )
        } else {
            self.canvas_size
        }
    }

    pub(super) fn clamp_pan_for_zoom(&self, pan: (f32, f32), zoom: f32) -> (f32, f32) {
        let Some(photo) = &self.current_photo else {
            return (0.0, 0.0);
        };
        let disp = self.display_size_for_zoom(photo, zoom);
        clamp_pan_offset(pan, disp, self.active_pan_viewport())
    }

    /// Applies 1:1 cursor-locked pan tracking inside image bounds with gentle Apple-Photos-style
    /// rubber-band resistance past edges and exponentially smoothed velocity sampling for flick inertia.
    pub fn apply_pan_drag(&mut self, pointer: (f32, f32), cx: &mut Context<Self>) {
        let Some(origin) = self.drag_origin else {
            return;
        };
        let Some(photo) = &self.current_photo else {
            return;
        };
        let disp = self.display_size_for_zoom(photo, self.effective_zoom());
        let travel = (pointer.0 - origin.0).hypot(pointer.1 - origin.1);
        self.pan_drag_total_travel = self.pan_drag_total_travel.max(travel);
        let next = compute_rubber_band_pan_drag(
            pointer,
            origin,
            self.drag_pan_start,
            disp,
            self.active_pan_viewport(),
        );
        let now = std::time::Instant::now();
        self.last_pan_move_at = now;
        self.pan_samples.push_back((now, next));
        while self.pan_samples.len() > 12
            || self
                .pan_samples
                .front()
                .is_some_and(|(t, _)| now.saturating_duration_since(*t).as_secs_f32() > 0.055)
        {
            self.pan_samples.pop_front();
        }
        // Time-windowed velocity estimator (~45ms window): immune to 500-1000Hz high-polling mouse jitter.
        if let Some(&(oldest_t, oldest_p)) = self.pan_samples.front() {
            let span = now.saturating_duration_since(oldest_t).as_secs_f32();
            if span >= 0.008 {
                self.pan_velocity = (
                    ((next.0 - oldest_p.0) / span).clamp(-3200.0, 3200.0),
                    ((next.1 - oldest_p.1) / span).clamp(-3200.0, 3200.0),
                );
            }
        }
        self.zoom_pan_link = None;
        self.pan_inertia_active = false;
        self.pan_x.snap_to(next.0);
        self.pan_y.snap_to(next.1);
        cx.notify();
    }

    /// Called on left-mouse-up after a zoomed canvas drag:
    /// - Rebounds overscrolled axes smoothly to the exact image edge via spring
    /// - Launches smooth exponential flick coasting when released with momentum.
    pub fn finish_pan_drag(&mut self, cx: &mut Context<Self>) {
        let Some(photo) = &self.current_photo else {
            self.pan_velocity = (0.0, 0.0);
            self.pan_inertia_active = false;
            return;
        };
        let disp = self.display_size_for_zoom(photo, self.effective_zoom());
        let vp = self.active_pan_viewport();
        let cur = (self.pan_x.value(), self.pan_y.value());
        let clamped = clamp_pan_offset(cur, disp, vp);
        let over_x = (cur.0 - clamped.0).abs() > 0.5;
        let over_y = (cur.1 - clamped.1).abs() > 0.5;

        if self.config.reduced_motion {
            self.pan_x.snap_to(clamped.0);
            self.pan_y.snap_to(clamped.1);
            self.pan_velocity = (0.0, 0.0);
            self.pan_inertia_active = false;
            cx.notify();
            return;
        }

        // Stale drag (user paused mouse >= 80ms before releasing) should stop without coasting.
        let recent_motion = self.last_pan_move_at.elapsed() < std::time::Duration::from_millis(80);
        if !recent_motion {
            self.pan_velocity = (0.0, 0.0);
        }
        if over_x {
            self.pan_velocity.0 = 0.0;
            self.pan_x.set_target(clamped.0);
        }
        if over_y {
            self.pan_velocity.1 = 0.0;
            self.pan_y.set_target(clamped.1);
        }
        let speed = (self.pan_velocity.0.powi(2) + self.pan_velocity.1.powi(2)).sqrt();
        self.pan_inertia_active = should_launch_pan_inertia(
            self.pan_drag_engaged,
            self.pan_drag_total_travel,
            speed,
            recent_motion,
            over_x && over_y,
        );
        if over_x || over_y || self.pan_inertia_active {
            cx.notify();
        }
    }

    /// Steps smooth post-release pan flick inertia; returns true while still coasting.
    pub(super) fn step_pan_inertia(&mut self, dt: f32) -> bool {
        if !self.pan_inertia_active || self.canvas_dragging || self.config.reduced_motion {
            self.pan_inertia_active = false;
            return false;
        }
        let Some(photo) = &self.current_photo else {
            self.pan_inertia_active = false;
            return false;
        };
        let disp = self.display_size_for_zoom(photo, self.effective_zoom());
        let vp = self.active_pan_viewport();
        let max_x = ((disp.0 - vp.0) * 0.5).max(0.0);
        let max_y = ((disp.1 - vp.1) * 0.5).max(0.0);

        let (mut ax, mut ay) = (false, false);
        // Only integrate axes with active inertial velocity so diagonal release never clobbers
        // an active rubber-band spring rebounding on the orthogonal axis!
        if self.pan_velocity.0.abs() > 0.01 {
            let (nx, nvx, moving_x) = step_inertial_coast(
                self.pan_x.value(),
                self.pan_velocity.0,
                -max_x,
                max_x,
                dt,
                7.2,
            );
            self.pan_x.snap_to(nx);
            self.pan_velocity.0 = nvx;
            ax = moving_x;
        }
        if self.pan_velocity.1.abs() > 0.01 {
            let (ny, nvy, moving_y) = step_inertial_coast(
                self.pan_y.value(),
                self.pan_velocity.1,
                -max_y,
                max_y,
                dt,
                7.2,
            );
            self.pan_y.snap_to(ny);
            self.pan_velocity.1 = nvy;
            ay = moving_y;
        }
        self.pan_inertia_active = ax || ay;
        self.pan_inertia_active
    }

    pub fn clamp_current_pan(&mut self) {
        let z = self.target_zoom();
        let (cx, cy) = self.clamp_pan_for_zoom((self.pan_x.target(), self.pan_y.target()), z);
        if self.config.reduced_motion || self.canvas_dragging {
            self.pan_x.snap_to(cx);
            self.pan_y.snap_to(cy);
        } else {
            self.pan_x.set_target(cx);
            self.pan_y.set_target(cy);
        }
    }

    fn maybe_request_full_res_roi(&mut self, target_zoom: f32) {
        if target_zoom < DETAIL_ZOOM || self.state.compare.is_some() {
            self.release_detail();
            return;
        }
        let Some(photo) = &self.current_photo else {
            return;
        };
        let orig_max = photo
            .display_frame
            .orig_width
            .max(photo.display_frame.orig_height);
        let disp_max = photo.display_frame.width.max(photo.display_frame.height);
        if orig_max <= disp_max {
            return;
        }
        if photo.generation != self.state.generation
            || self.state.current_path() != Some(photo.path.as_path())
            || self.accepts_full_res(photo.generation, &photo.path)
        {
            return;
        }
        let Some(entry) = self.state.current_entry() else {
            return;
        };
        if entry.is_video() {
            return;
        }
        self.full_res_requested_for = Some((photo.generation, photo.path.clone()));
        self.full_res_frame = None;
        let true_raw = self.state.active_layer == ActiveLayer::RawTrueSensor;
        let version = entry.version_for_layer(self.state.active_layer);
        self.cache.request_layer(
            self.state.current_index,
            self.state.generation,
            photo.path.clone(),
            version.mtime_secs,
            version.size_bytes,
            0,
            true_raw,
        );
    }

    pub fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom_to_fit_inner(false, cx);
    }

    fn zoom_to_fit_inner(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.release_detail();
        let old_visual = self.effective_zoom();
        let fit = self.compute_fit_zoom();
        self.zoom_fit_mode = true;
        self.pan_inertia_active = false;
        self.pan_velocity = (0.0, 0.0);

        let already_at_fit = (old_visual - fit).abs() < 0.002
            && self.pan_x.value().abs() < 0.5
            && self.pan_y.value().abs() < 0.5;
        if self.config.reduced_motion || immediate || already_at_fit {
            self.zoom_fit_animating = false;
            self.snap_zoom_to(fit);
            self.pan_x.snap_to(0.0);
            self.pan_y.snap_to(0.0);
        } else {
            // Smoothly animate BOTH log-scale AND pan in exact geometric lockstep back to Fit!
            let cur_pan = (self.pan_x.value(), self.pan_y.value());
            self.zoom_fit_animating = true;
            if self.is_zoom_settled() {
                self.zoom_spring.snap_to(old_visual.ln());
            }
            self.zoom_spring.set_target(fit.ln());
            self.zoom_pan_link = Some(ZoomPanLink {
                start_zoom: old_visual,
                target_zoom: fit,
                start_pan: cur_pan,
                target_pan: (0.0, 0.0),
            });
            self.pan_x.set_target(0.0);
            self.pan_y.set_target(0.0);
        }
        cx.notify();
    }

    pub fn zoom_to_actual(&mut self, cx: &mut Context<Self>) {
        self.set_zoom_target_inner(1.0, false, cx);
    }

    pub fn reset_zoom_pan_instant(&mut self) {
        self.release_detail();
        self.zoom_fit_mode = true;
        self.zoom_fit_animating = false;
        let fit = self.compute_fit_zoom();
        self.snap_zoom_to(fit);
        self.pan_x.snap_to(0.0);
        self.pan_y.snap_to(0.0);
        self.pan_velocity = (0.0, 0.0);
        self.pan_inertia_active = false;
        self.pan_drag_engaged = false;
        self.pan_drag_total_travel = 0.0;
        self.pan_samples.clear();
    }

    pub fn compute_fit_zoom(&self) -> f32 {
        let Some(photo) = &self.current_photo else {
            return 1.0;
        };
        let (iw, ih) = self.photo_size(photo);
        let vp = self.active_pan_viewport();
        let (pad_w, pad_h) = if self.state.compare.is_some() {
            (12.0, 12.0)
        } else {
            (24.0, 16.0)
        };
        let dpi = self.display_scale_factor.max(1.0);
        let cw_phys = (vp.0 - pad_w).max(100.0) * dpi;
        let ch_phys = (vp.1 - pad_h).max(100.0) * dpi;
        (cw_phys / iw).min(ch_phys / ih).min(1.0)
    }

    pub fn effective_zoom(&self) -> f32 {
        if self.zoom_fit_mode && !self.zoom_fit_animating {
            self.compute_fit_zoom()
        } else {
            self.zoom_value()
        }
    }

    /// Target zoom factor (always used as the base for sequential wheel/key zoom steps
    /// so rapid inputs never lose delta to an in-flight spring).
    pub fn target_zoom(&self) -> f32 {
        if self.zoom_fit_mode {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.target().exp().clamp(0.05, MAX_ZOOM_FACTOR)
        }
    }

    /// Returns true whenever the rendered image overflows the viewport in either axis
    /// (so left-drag pans 1:1 instead of triggering file drag-out).
    pub fn can_pan_current_photo(&self) -> bool {
        if self.zoom_fit_mode {
            return false;
        }
        let Some(photo) = &self.current_photo else {
            return false;
        };
        let disp = self.display_size_for_zoom(photo, self.target_zoom());
        let vp = self.active_pan_viewport();
        disp.0 > vp.0 + 1.0 || disp.1 > vp.1 + 1.0
    }

    pub fn is_unzoomed(&self) -> bool {
        !self.can_pan_current_photo()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumaview_codec::{ColorSpaceInfo, DecodeSource};

    #[test]
    fn panning_reaches_all_four_corners_without_an_oversized_texture() {
        let size = (8000, 6000);
        let display = (8000.0, 6000.0);
        let canvas = (1920.0, 1080.0);
        let max_tile = TILE + MIN_TAIL_TILE - 1;
        for (dx, x) in [(3040.0, 0), (-3040.0, 7999)] {
            for (dy, y) in [(2460.0, 0), (-2460.0, 5999)] {
                let visible = visible_regions(size, display, (dx, dy), canvas);
                assert!(visible.len() <= 12);
                assert!(visible.iter().all(|r| r.w <= max_tile
                    && r.h <= max_tile
                    && r.x + r.w <= size.0
                    && r.y + r.h <= size.1));
                assert!(
                    visible
                        .iter()
                        .any(|r| (r.x..r.x + r.w).contains(&x) && (r.y..r.y + r.h).contains(&y))
                );
            }
        }
    }

    #[test]
    fn fractional_zoom_covers_each_visible_pixel_exactly_once() {
        let size = (4000, 3000);
        let regions = visible_regions(size, (6000.0, 4500.0), (300.0, -150.0), (1200.0, 900.0));
        // Source center (1800,1600), visible area 800x600.
        for y in [1300, 1535, 1536, 1899] {
            for x in [1400, 1535, 1536, 2199] {
                assert_eq!(
                    regions
                        .iter()
                        .filter(|r| (r.x..r.x + r.w).contains(&x) && (r.y..r.y + r.h).contains(&y))
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn rotated_and_mirrored_tiles_match_whole_frame_without_mutating_it() {
        let source = DecodedFrame {
            width: 7,
            height: 5,
            orig_width: 7,
            orig_height: 5,
            bgra_pixels: Arc::new((0..140u8).collect()),
            source: DecodeSource::Raster,
            color_space: ColorSpaceInfo::Srgb,
        };
        let original = source.bgra_pixels.as_ref().clone();
        for quarter_turns in 0..4 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let tr = TransformState {
                        quarter_turns,
                        flip_h,
                        flip_v,
                    };
                    let r = Region {
                        x: 1,
                        y: 2,
                        w: 3,
                        h: 2,
                    };
                    let actual = crop_tile(&source, tr, r);
                    let full = apply_transform_bgra(&source, tr);
                    let expected = crop_roi_bgra(&full, r.x, r.y, r.w, r.h, r.w, r.h);
                    assert_eq!((actual.width, actual.height), (r.w, r.h));
                    assert_eq!(actual.bgra_pixels, expected.bgra_pixels, "{tr:?}");
                }
            }
        }
        assert_eq!(*source.bgra_pixels, original);
    }

    #[test]
    fn high_res_7835x5223_tiles_avoid_small_shared_atlas_edge_slivers() {
        // GPUI packs tiles with BOTH width <= 512 and height <= 512 into a 0-padding shared atlas
        // (directx_atlas.rs DEDICATED_TEXTURE_THRESHOLD = 512), causing bilinear black bleed.
        // A 7835x5223 photo has 7835 % 768 = 155 and 5223 % 768 = 615 (or rotated: 155x155 corner!).
        let size = (7835, 5223);
        let regions = visible_regions(size, (12065.9, 8043.42), (-5400.0, -3500.0), (1400.0, 900.0));
        assert!(!regions.is_empty());
        for r in &regions {
            assert!(
                r.w > 512 || r.h > 512,
                "tile {r:?} would fall into GPUI's 0-padding shared atlas (<=512 on both axes)"
            );
            assert!(
                r.w > 512 && r.h > 512,
                "tile {r:?} has an unnecessarily narrow edge sliver (<=512)"
            );
        }
    }

    #[test]
    fn adjacent_tiles_have_zero_device_pixel_seam_across_all_windows_dpis() {
        // Exact mirror of GPUI's taffy.rs (`round_half_toward_zero`) + window.rs (`snap_bounds`).
        let round_half_toward_zero = |v: f32| -> f32 {
            let frac = v.fract().abs();
            if (frac - 0.5).abs() < 1e-6 {
                v.trunc()
            } else {
                v.round()
            }
        };

        let size = (7835u32, 5223u32);
        let zoom = 1.54f32;
        let display = (size.0 as f32 * zoom, size.1 as f32 * zoom);
        let sx = display.0 / size.0 as f32;
        let sy = display.1 / size.1 as f32;
        let canvas = (1440.0f32, 860.0f32);

        for dpi in [1.0f32, 1.25, 1.5, 1.75, 2.0, 2.5] {
            for step in 0..80 {
                let pan_x = -2000.0 + step as f32 * 51.37;
                let pan_y = -1500.0 + step as f32 * 37.89;
                let photo_left = snap_to_device_px((canvas.0 - display.0) * 0.5 + pan_x, dpi);
                let photo_top = snap_to_device_px((canvas.1 - display.1) * 0.5 + pan_y, dpi);
                let parent_x = photo_left * dpi;
                let parent_y = (48.0 + photo_top) * dpi;

                let regions = visible_regions(size, display, (pan_x, pan_y), canvas);
                let mut rects: HashMap<Region, (f32, f32, f32, f32)> = HashMap::new();
                for &r in &regions {
                    let (lx, ly, lw, lh) = tile_logical_rect(r, sx, sy, dpi);
                    // Simulate Taffy layout_bounds + window.snap_bounds
                    let ox = parent_x + lx * dpi;
                    let oy = parent_y + ly * dpi;
                    let fx = ox + lw * dpi;
                    let fy = oy + lh * dpi;
                    let s_l = round_half_toward_zero(ox);
                    let s_t = round_half_toward_zero(oy);
                    let s_r = round_half_toward_zero(fx);
                    let s_b = round_half_toward_zero(fy);
                    // Round-trip through logical Pixels -> snap_bounds
                    let b_l = (s_l / dpi * dpi).round();
                    let b_t = (s_t / dpi * dpi).round();
                    let b_r = ((s_l / dpi + (s_r - s_l) / dpi) * dpi).round();
                    let b_b = ((s_t / dpi + (s_b - s_t) / dpi) * dpi).round();
                    rects.insert(r, (b_l, b_t, b_r, b_b));
                }

                for &a in &regions {
                    let ra = rects[&a];
                    for &b in &regions {
                        let rb = rects[&b];
                        if a.x == b.x && a.y + a.h == b.y {
                            assert_eq!(
                                ra.3, rb.1,
                                "horizontal seam gap at dpi={dpi} step={step}: {a:?} bottom={} vs {b:?} top={}",
                                ra.3, rb.1
                            );
                        }
                        if a.y == b.y && a.x + a.w == b.x {
                            assert_eq!(
                                ra.2, rb.0,
                                "vertical seam gap at dpi={dpi} step={step}: {a:?} right={} vs {b:?} left={}",
                                ra.2, rb.0
                            );
                        }
                    }
                }
            }
        }
    }
}
