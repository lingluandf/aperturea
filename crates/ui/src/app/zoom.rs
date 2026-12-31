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
    MAX_ZOOM_FACTOR, clamp_pan_offset, compute_cursor_zoom_pan, compute_rubber_band_pan_drag,
    compute_wheel_zoom_target, step_inertial_coast,
};

const DETAIL_ZOOM: f32 = 0.70;
const TILE: u32 = 768;

#[derive(Default)]
pub(super) struct ZoomTiles {
    images: HashMap<Region, Arc<RenderImage>>,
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

fn visible_regions(
    size: (u32, u32),
    display: (f32, f32),
    pan: (f32, f32),
    canvas: (f32, f32),
) -> Vec<Region> {
    let axis = |n: u32, span: f32, offset: f32, viewport: f32| {
        let scale = n as f32 / span;
        let start = ((span - viewport) * 0.5 - offset) * scale;
        let end = ((span + viewport) * 0.5 - offset) * scale;
        let first = (start.floor() as u32).min(n) / TILE;
        let last = (end.ceil() as u32).min(n).div_ceil(TILE);
        first..last
    };
    let xs = axis(size.0, display.0, pan.0, canvas.0);
    let ys = axis(size.1, display.1, pan.1, canvas.1);
    let mut regions = Vec::new();
    for row in ys {
        for col in xs.clone() {
            let (x, y) = (col * TILE, row * TILE);
            regions.push(Region {
                x,
                y,
                w: TILE.min(size.0 - x),
                h: TILE.min(size.1 - y),
            });
        }
    }
    regions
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

    pub(crate) fn single_photo_layout(&self, photo: &RenderedPhoto) -> ((f32, f32), (f32, f32)) {
        let (w, h) = self.photo_size(photo);
        let scale = self.effective_zoom() * self.rotate_pulse.value().clamp(0.85, 1.05);
        let sx = self.flip_h_anim.value().clamp(0.05, 1.05);
        let sy = self.flip_v_anim.value().clamp(0.05, 1.05);
        let display = ((w * scale * sx).max(1.0), (h * scale * sy).max(1.0));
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

    pub(super) fn release_detail(&mut self) {
        self.full_res_frame = None;
        self.full_res_requested_for = None;
        for (_, image) in self.zoom_tiles.images.drain() {
            self.retired_images.retire(image);
        }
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
        // While animating from fit, never build a full-image tile grid.
        if self.effective_zoom() < DETAIL_ZOOM
            || self.flip_h_anim.value() < 0.95
            || self.flip_v_anim.value() < 0.95
        {
            return Vec::new();
        }
        let tr = photo.transform;
        let size = oriented_size(frame.width, frame.height, tr);
        let (display, pan) = self.single_photo_layout(photo);
        let regions = visible_regions(size, display, pan, self.canvas_size);
        let tiles = &mut self.zoom_tiles;
        let unchanged = tiles.generation == generation && tiles.transform == tr;
        tiles.generation = generation;
        tiles.transform = tr;
        tiles.images.retain(|region, image| {
            if unchanged && regions.contains(region) {
                true
            } else {
                self.retired_images.retire(Arc::clone(image));
                false
            }
        });
        let missing: Vec<_> = regions
            .iter()
            .copied()
            .filter(|r| !tiles.images.contains_key(r))
            .collect();
        if !missing.is_empty() {
            // One batch at a time. A subsequent repaint recomputes the latest viewport.
            if !tiles.busy {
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
                            app.zoom_tiles.images.extend(images);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            // Paint only the proxy until every visible tile is ready, including for transparent PNGs.
            return Vec::new();
        }
        let sx = display.0 / size.0 as f32;
        let sy = display.1 / size.1 as f32;
        regions
            .into_iter()
            .map(|r| {
                img(Arc::clone(&tiles.images[&r]))
                    .absolute()
                    .left(px(r.x as f32 * sx))
                    .top(px(r.y as f32 * sy))
                    .w(px(r.w as f32 * sx))
                    .h(px(r.h as f32 * sy))
                    .object_fit(ObjectFit::Fill)
                    .into_any_element()
            })
            .collect()
    }

    /// Zooms smoothly around the current viewport center (used by +/- buttons, keyboard +/-,
    /// ZoomMenu presets, and the bottom zoom slider), scaling `(pan_x, pan_y)` proportionally
    /// so whatever detail sits at viewport center stays locked in place instead of drifting.
    pub fn set_zoom_target(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom_target_inner(factor, false, cx);
    }

    /// Immediate/smooth zoom helper for live slider dragging vs discrete button clicks.
    pub fn set_zoom_target_from_slider(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom_target_inner(factor, false, cx);
    }

    fn set_zoom_target_inner(&mut self, factor: f32, immediate: bool, cx: &mut Context<Self>) {
        let fit = self.compute_fit_zoom();
        let old_visual = self.effective_zoom();
        let old_target = self.target_zoom();
        let min_zoom = (fit * 0.5).clamp(0.05, 0.25);
        let clamped = factor.clamp(min_zoom, MAX_ZOOM_FACTOR);

        // Preserve viewport center anchor when scaling from a panned view.
        let ratio = clamped / old_target.max(0.001);
        let scaled_pan = (self.pan_x.target() * ratio, self.pan_y.target() * ratio);
        let (clamped_x, clamped_y) = self.clamp_pan_for_zoom(scaled_pan, clamped);

        let was_settled_fit = self.zoom_fit_mode && !self.zoom_fit_animating;
        self.zoom_fit_mode = false;
        self.zoom_fit_animating = false;
        self.pan_inertia_active = false;
        self.pan_velocity = (0.0, 0.0);

        if self.config.reduced_motion || immediate {
            self.zoom_spring.snap_to(clamped);
            self.pan_x.snap_to(clamped_x);
            self.pan_y.snap_to(clamped_y);
        } else {
            if was_settled_fit {
                self.zoom_spring.snap_to(old_visual);
            }
            self.zoom_spring.set_target(clamped);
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
        // Compute anchor strictly in target space so rapid consecutive wheel notches
        // stay mathematically locked onto the exact pixel under the pointer.
        let (nx, ny) = compute_cursor_zoom_pan(
            (self.pan_x.target(), self.pan_y.target()),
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
            self.zoom_spring.snap_to(new_zoom);
            self.pan_x.snap_to(clamped_x);
            self.pan_y.snap_to(clamped_y);
        } else {
            if was_settled_fit {
                self.zoom_spring.snap_to(old_visual);
            }
            self.zoom_spring.set_target(new_zoom);
            self.pan_x.set_target(clamped_x);
            self.pan_y.set_target(clamped_y);
        }
        self.maybe_request_full_res_roi(new_zoom);
        cx.notify();
    }

    /// Double-click / middle-click 100% focus inspection anchored directly on the clicked point.
    pub fn zoom_to_actual_at_cursor(
        &mut self,
        cursor_in_viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        self.set_zoom_at_cursor_inner(1.0, cursor_in_viewport, false, cx);
    }

    fn zoom_anchor_center(&self, cursor_x: f32) -> (f32, f32) {
        if self.state.compare.is_some() {
            let half_w = self.canvas_size.0 * 0.5;
            let cx = if cursor_x < half_w {
                half_w * 0.5
            } else {
                half_w * 1.5
            };
            let cy = 48.0 + 44.0 + (self.canvas_size.1 - 50.0) * 0.5;
            (cx, cy)
        } else {
            (self.canvas_size.0 * 0.5, 48.0 + self.canvas_size.1 * 0.5)
        }
    }

    fn active_pan_viewport(&self) -> (f32, f32) {
        if self.state.compare.is_some() {
            (
                ((self.canvas_size.0 - 20.0) * 0.5).max(120.0),
                (self.canvas_size.1 - 62.0).max(120.0),
            )
        } else {
            self.canvas_size
        }
    }

    fn clamp_pan_for_zoom(&self, pan: (f32, f32), zoom: f32) -> (f32, f32) {
        let Some(photo) = &self.current_photo else {
            return (0.0, 0.0);
        };
        let (w, h) = self.photo_size(photo);
        clamp_pan_offset(pan, (w * zoom, h * zoom), self.active_pan_viewport())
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
        let z = self.effective_zoom();
        let (w, h) = self.photo_size(photo);
        let prev = (self.pan_x.value(), self.pan_y.value());
        let next = compute_rubber_band_pan_drag(
            pointer,
            origin,
            self.drag_pan_start,
            (w * z, h * z),
            self.active_pan_viewport(),
        );
        let now = std::time::Instant::now();
        let dt = now
            .saturating_duration_since(self.last_pan_move_at)
            .as_secs_f32()
            .clamp(0.004, 0.08);
        self.last_pan_move_at = now;
        let inst_vx = (next.0 - prev.0) / dt;
        let inst_vy = (next.1 - prev.1) / dt;
        self.pan_velocity = (
            (self.pan_velocity.0 * 0.45 + inst_vx * 0.55).clamp(-3200.0, 3200.0),
            (self.pan_velocity.1 * 0.45 + inst_vy * 0.55).clamp(-3200.0, 3200.0),
        );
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
        let z = self.effective_zoom();
        let (w, h) = self.photo_size(photo);
        let vp = self.active_pan_viewport();
        let cur = (self.pan_x.value(), self.pan_y.value());
        let clamped = clamp_pan_offset(cur, (w * z, h * z), vp);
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
        self.pan_inertia_active = speed > 90.0 && (!over_x || !over_y);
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
        let z = self.effective_zoom();
        let (w, h) = self.photo_size(photo);
        let vp = self.active_pan_viewport();
        let max_x = ((w * z - vp.0) * 0.5).max(0.0);
        let max_y = ((h * z - vp.1) * 0.5).max(0.0);

        let (nx, nvx, ax) =
            step_inertial_coast(self.pan_x.value(), self.pan_velocity.0, -max_x, max_x, dt, 7.5);
        let (ny, nvy, ay) =
            step_inertial_coast(self.pan_y.value(), self.pan_velocity.1, -max_y, max_y, dt, 7.5);
        self.pan_x.snap_to(nx);
        self.pan_y.snap_to(ny);
        self.pan_velocity = (nvx, nvy);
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
            self.zoom_spring.snap_to(fit);
            self.pan_x.snap_to(0.0);
            self.pan_y.snap_to(0.0);
        } else {
            // Smoothly animate BOTH scale AND pan simultaneously back to Fit-to-Window!
            self.zoom_fit_animating = true;
            if self.zoom_spring.is_settled() {
                self.zoom_spring.snap_to(old_visual);
            }
            self.zoom_spring.set_target(fit);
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
        self.zoom_spring.snap_to(fit);
        self.pan_x.snap_to(0.0);
        self.pan_y.snap_to(0.0);
        self.pan_velocity = (0.0, 0.0);
        self.pan_inertia_active = false;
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
        let cw = (vp.0 - pad_w).max(100.0);
        let ch = (vp.1 - pad_h).max(100.0);
        (cw / iw).min(ch / ih).min(1.0)
    }

    pub fn effective_zoom(&self) -> f32 {
        if self.zoom_fit_mode && !self.zoom_fit_animating {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.value().clamp(0.05, MAX_ZOOM_FACTOR)
        }
    }

    /// Target zoom factor (always used as the base for sequential wheel/key zoom steps
    /// so rapid inputs never lose delta to an in-flight spring).
    pub fn target_zoom(&self) -> f32 {
        if self.zoom_fit_mode {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.target().clamp(0.05, MAX_ZOOM_FACTOR)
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
        let z = self.target_zoom();
        let (w, h) = self.photo_size(photo);
        let vp = self.active_pan_viewport();
        w * z > vp.0 + 1.0 || h * z > vp.1 + 1.0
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
        for (dx, x) in [(3040.0, 0), (-3040.0, 7999)] {
            for (dy, y) in [(2460.0, 0), (-2460.0, 5999)] {
                let visible = visible_regions(size, display, (dx, dy), canvas);
                assert!(visible.len() <= 12);
                assert!(visible.iter().all(|r| r.w <= TILE
                    && r.h <= TILE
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
}
