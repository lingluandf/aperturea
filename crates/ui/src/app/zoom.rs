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
use crate::interaction::{clamp_pan_offset, compute_cursor_zoom_pan};

const DETAIL_ZOOM: f32 = 0.95;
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
        let pan = (
            self.pan_x.value() + self.page_slide_spring.value(),
            self.pan_y.value(),
        );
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

    pub fn set_zoom_target(&mut self, factor: f32, cx: &mut Context<Self>) {
        let clamped = factor.clamp(0.05, 8.0);
        self.zoom_fit_mode = false;
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(clamped);
        } else {
            self.zoom_spring.set_target(clamped);
        }
        self.clamp_current_pan();
        self.maybe_request_full_res_roi(clamped);
        cx.notify();
    }

    /// Zooms smoothly anchored to the mouse cursor position inside the viewport.
    pub fn set_zoom_at_cursor(
        &mut self,
        factor: f32,
        cursor_in_viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let old_zoom = self.effective_zoom();
        let new_zoom = factor.clamp(0.05, 8.0);
        let canvas_center_x = self.canvas_size.0 * 0.5;
        let canvas_center_y = 48.0 + self.canvas_size.1 * 0.5;
        let rel = (
            cursor_in_viewport.0 - canvas_center_x,
            cursor_in_viewport.1 - canvas_center_y,
        );
        let (nx, ny) = compute_cursor_zoom_pan(
            (self.pan_x.target(), self.pan_y.target()),
            rel,
            old_zoom,
            new_zoom,
        );
        self.zoom_fit_mode = false;
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(new_zoom);
            self.pan_x.snap_to(nx);
            self.pan_y.snap_to(ny);
        } else {
            self.zoom_spring.set_target(new_zoom);
            self.pan_x.set_target(nx);
            self.pan_y.set_target(ny);
        }
        self.clamp_current_pan();
        self.maybe_request_full_res_roi(new_zoom);
        cx.notify();
    }

    pub fn clamp_current_pan(&mut self) {
        let Some(photo) = &self.current_photo else {
            return;
        };
        let z = if self.zoom_fit_mode {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.target().clamp(0.05, 8.0)
        };
        let (w, h) = self.photo_size(photo);
        let disp = (w * z, h * z);
        let (cx, cy) = clamp_pan_offset(
            (self.pan_x.target(), self.pan_y.target()),
            disp,
            self.canvas_size,
        );
        if self.config.reduced_motion {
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
        self.release_detail();
        self.zoom_fit_mode = true;
        let fit = self.compute_fit_zoom();
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(fit);
            self.pan_x.snap_to(0.0);
            self.pan_y.snap_to(0.0);
        } else {
            self.zoom_spring.set_target(fit);
            self.pan_x.set_target(0.0);
            self.pan_y.set_target(0.0);
        }
        self.pan_velocity = (0.0, 0.0);
        cx.notify();
    }

    pub fn zoom_to_actual(&mut self, cx: &mut Context<Self>) {
        self.zoom_fit_mode = false;
        if self.config.reduced_motion {
            self.zoom_spring.snap_to(1.0);
        } else {
            self.zoom_spring.set_target(1.0);
        }
        self.clamp_current_pan();
        self.maybe_request_full_res_roi(1.0);
        cx.notify();
    }

    pub fn reset_zoom_pan_instant(&mut self) {
        self.release_detail();
        self.zoom_fit_mode = true;
        let fit = self.compute_fit_zoom();
        self.zoom_spring.snap_to(fit);
        self.pan_x.snap_to(0.0);
        self.pan_y.snap_to(0.0);
        self.pan_velocity = (0.0, 0.0);
    }

    pub fn compute_fit_zoom(&self) -> f32 {
        let Some(photo) = &self.current_photo else {
            return 1.0;
        };
        let (iw, ih) = self.photo_size(photo);
        let cw = (self.canvas_size.0 - 24.0).max(100.0);
        let ch = (self.canvas_size.1 - 16.0).max(100.0);
        (cw / iw).min(ch / ih).min(1.0)
    }

    pub fn effective_zoom(&self) -> f32 {
        if self.zoom_fit_mode {
            self.compute_fit_zoom()
        } else {
            self.zoom_spring.value().clamp(0.05, 8.0)
        }
    }

    pub fn is_unzoomed(&self) -> bool {
        self.zoom_fit_mode || self.zoom_spring.target() <= self.compute_fit_zoom() * 1.02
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
