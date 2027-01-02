//! Virtualized, horizontally draggable floating thumbnail filmstrip dock:
//! - Dynamic viewport virtualization (supports thousands of photos with zero 11-tile cap)
//! - 1:1 horizontal drag-panning with release flick inertia + soft edge bounce
//! - Mouse-wheel horizontal scrolling & interactive bottom scrub scrollbar with active-photo marker
//! - Vertical drag-up gesture separation for native Windows OLE file copy (zero conflict with panning)
//! - On-demand visible thumbnail loading & crisp hover filename + index preview pill.

use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    AppContext, Context, MouseButton, MouseDownEvent, ObjectFit, ScrollDelta, ScrollEvent, canvas,
    div, img, px,
};
use lumaview_codec::raster::decode_thumbnail;

use crate::app::{LumaViewApp, format_short_duration, frame_to_render_image};
use crate::icons;
use crate::components::button::svg_icon;
use crate::interaction::{
    FILMSTRIP_PAD_X, FILMSTRIP_PITCH, FILMSTRIP_TILE_H, FILMSTRIP_TILE_W, FilmstripDragIntent,
    compute_filmstrip_visible_range, filmstrip_center_scroll_for, filmstrip_content_width,
    filmstrip_max_scroll, rubber_band_axis, step_inertial_coast,
};
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    /// Centers the virtualized filmstrip scroll spring smoothly on `state.current_index`.
    pub(crate) fn center_filmstrip_on_active(&mut self, snap: bool) {
        let total = self.state.entries.len();
        let (_, _, raw_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = if raw_w > 60.0 {
            raw_w
        } else {
            (self.viewport_size.0 - 40.0).max(200.0)
        };
        let target = filmstrip_center_scroll_for(self.state.current_index, total, vp_w);
        self.filmstrip_inertia_active = false;
        self.filmstrip_velocity = 0.0;
        if snap || self.config.reduced_motion {
            self.filmstrip_scroll_x.snap_to(target);
        } else {
            self.filmstrip_scroll_x.set_target(target);
        }
    }

    pub(crate) fn apply_filmstrip_pan_drag(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        let Some((origin_x, _)) = self.filmstrip_drag_origin else {
            return;
        };
        let total = self.state.entries.len();
        let (_, _, raw_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = raw_w.max(200.0);
        let max_scroll = filmstrip_max_scroll(total, vp_w);
        if max_scroll <= 0.5 {
            return;
        }
        let prev = self.filmstrip_scroll_x.value();
        // Dragging finger/mouse right pulls content right (scroll_x decreases).
        let raw = self.filmstrip_drag_scroll_start - (pointer_x - origin_x);
        let mid = max_scroll * 0.5;
        let next = mid + rubber_band_axis(raw - mid, mid, 72.0);

        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_filmstrip_move_at)
            .as_secs_f32()
            .clamp(0.004, 0.08);
        self.last_filmstrip_move_at = now;
        let inst_v = (next - prev) / dt;
        self.filmstrip_velocity = (self.filmstrip_velocity * 0.45 + inst_v * 0.55).clamp(-4500.0, 4500.0);
        self.filmstrip_inertia_active = false;
        self.filmstrip_scroll_x.snap_to(next);
        cx.notify();
    }

    pub(crate) fn finish_filmstrip_drag(&mut self, cx: &mut Context<Self>) {
        let total = self.state.entries.len();
        let (_, _, raw_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = raw_w.max(200.0);
        let max_scroll = filmstrip_max_scroll(total, vp_w);
        let cur = self.filmstrip_scroll_x.value();
        let clamped = cur.clamp(0.0, max_scroll);
        let overscrolled = (cur - clamped).abs() > 0.5;

        if self.config.reduced_motion {
            self.filmstrip_scroll_x.snap_to(clamped);
            self.filmstrip_velocity = 0.0;
            self.filmstrip_inertia_active = false;
            cx.notify();
            return;
        }
        if overscrolled {
            self.filmstrip_velocity = 0.0;
            self.filmstrip_inertia_active = false;
            self.filmstrip_scroll_x.set_target(clamped);
            cx.notify();
            return;
        }
        let recent = self.last_filmstrip_move_at.elapsed() < std::time::Duration::from_millis(85);
        if recent && self.filmstrip_velocity.abs() > 110.0 {
            self.filmstrip_inertia_active = true;
            cx.notify();
        } else {
            self.filmstrip_velocity = 0.0;
            self.filmstrip_inertia_active = false;
        }
    }

    pub(crate) fn apply_filmstrip_scrollbar_scrub(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        let total = self.state.entries.len();
        let (_, _, raw_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = raw_w.max(200.0);
        let content_w = filmstrip_content_width(total);
        let max_scroll = filmstrip_max_scroll(total, vp_w);
        if max_scroll <= 0.5 {
            return;
        }
        let (left, width) = *self.filmstrip_scrollbar_bounds.lock();
        let sb_w = width.max(1.0);
        // Center the proportional scrollbar thumb onto the clicked/dragged pointer so clicking
        // near the left or right end smoothly reaches exact 0.0 or max_scroll!
        let thumb_frac = (vp_w / content_w.max(1.0)).clamp(0.08, 1.0);
        let thumb_w = (sb_w * thumb_frac).max(34.0).min(sb_w);
        let usable = (sb_w - thumb_w).max(1.0);
        let ratio = ((pointer_x - left - thumb_w * 0.5) / usable).clamp(0.0, 1.0);
        self.filmstrip_inertia_active = false;
        self.filmstrip_velocity = 0.0;
        self.filmstrip_scroll_x.snap_to(ratio * max_scroll);
        cx.notify();
    }

    pub(crate) fn step_filmstrip_inertia(&mut self, dt: f32) -> bool {
        if !self.filmstrip_inertia_active
            || self.filmstrip_dragging
            || self.filmstrip_scrollbar_dragging
            || self.config.reduced_motion
        {
            self.filmstrip_inertia_active = false;
            return false;
        }
        let total = self.state.entries.len();
        let (_, _, raw_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = raw_w.max(200.0);
        let max_scroll = filmstrip_max_scroll(total, vp_w);
        let (next, next_v, moving) = step_inertial_coast(
            self.filmstrip_scroll_x.value(),
            self.filmstrip_velocity,
            0.0,
            max_scroll,
            dt,
            6.8,
        );
        self.filmstrip_scroll_x.snap_to(next);
        self.filmstrip_velocity = next_v;
        self.filmstrip_inertia_active = moving;
        moving
    }

    pub(crate) fn scroll_filmstrip_by(&mut self, delta_px: f32, cx: &mut Context<Self>) {
        let total = self.state.entries.len();
        let (_, _, raw_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = raw_w.max(200.0);
        let max_scroll = filmstrip_max_scroll(total, vp_w);
        if max_scroll <= 0.5 {
            return;
        }
        self.filmstrip_inertia_active = false;
        self.filmstrip_velocity = 0.0;
        let base = self.filmstrip_scroll_x.target();
        let target = (base + delta_px).clamp(0.0, max_scroll);
        if self.config.reduced_motion {
            self.filmstrip_scroll_x.snap_to(target);
        } else {
            self.filmstrip_scroll_x.set_target(target);
        }
        cx.notify();
    }

    fn request_visible_filmstrip_thumb(&mut self, primary: std::path::PathBuf, cx: &mut Context<Self>) {
        // Cap concurrent on-demand filmstrip thumbnail decodes to 4 so scrolling far away
        // fills live thumbnails smoothly without competing against hero decoding.
        if self.filmstrip_thumb_in_flight.len() >= 4
            || !self.filmstrip_thumb_in_flight.insert(primary.clone())
        {
            return;
        }
        let path_for_job = primary.clone();
        let job = cx.background_spawn(async move {
            let decoded = decode_thumbnail(&path_for_job, 256).ok()?;
            Some((path_for_job, frame_to_render_image(&decoded)))
        });
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |app, cx| {
                app.filmstrip_thumb_in_flight.remove(&primary);
                if let Some((path, image)) = res {
                    let evicted = app.thumb_images.insert(path, image);
                    app.retired_images.retire_opt(evicted);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_filmstrip(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.filmstrip_presence.progress();
        let total = self.state.entries.len();
        if total == 0 {
            return div().id("filmstrip-dock").h(px(0.0)).overflow_hidden();
        }

        let current = self.state.current_index;
        let (_, _, painted_w) = *self.filmstrip_viewport_bounds.lock();
        let vp_w = if painted_w > 60.0 {
            painted_w
        } else {
            (self.viewport_size.0 - 32.0).max(200.0)
        };
        let content_w = filmstrip_content_width(total);
        let max_scroll = filmstrip_max_scroll(total, vp_w);
        let scrollable = max_scroll > 1.0;
        let scroll_px = if scrollable {
            self.filmstrip_scroll_x.value()
        } else {
            0.0
        };
        let clamped_scroll = scroll_px.clamp(0.0, max_scroll);
        let visible = compute_filmstrip_visible_range(clamped_scroll, vp_w, total, 3);
        let center_offset = if scrollable {
            0.0
        } else {
            ((vp_w - content_w) * 0.5).max(0.0)
        };

        let height = (if scrollable { 94.0 } else { 84.0 }) * p;
        let slide_y = (1.0 - p) * 20.0;
        let vp_bounds_sink = Arc::clone(&self.filmstrip_viewport_bounds);
        let sb_bounds_sink = Arc::clone(&self.filmstrip_scrollbar_bounds);

        let mut track = div()
            .id("filmstrip-viewport")
            .w_full()
            .h(px(FILMSTRIP_TILE_H + 6.0))
            .relative()
            .overflow_hidden()
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _window, cx| {
                cx.stop_propagation();
                let delta = match ev.delta {
                    ScrollDelta::Lines(pt) => {
                        let axis = if pt.x.abs() > pt.y.abs() { -pt.x } else { -pt.y };
                        axis * FILMSTRIP_PITCH * 0.9
                    }
                    ScrollDelta::Pixels(pt) => {
                        let px_x = f32::from(pt.x);
                        let px_y = f32::from(pt.y);
                        if px_x.abs() > px_y.abs() {
                            -px_x * 1.4
                        } else {
                            -px_y * 1.4
                        }
                    }
                };
                if delta.abs() > 0.5 {
                    this.scroll_filmstrip_by(delta, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let x = f32::from(ev.position.x);
                    let y = f32::from(ev.position.y);
                    this.filmstrip_dragging = true;
                    this.filmstrip_drag_origin = Some((x, y));
                    this.filmstrip_drag_scroll_start = this.filmstrip_scroll_x.value();
                    this.filmstrip_drag_intent = FilmstripDragIntent::Undecided;
                    this.filmstrip_drag_entry = None;
                    this.filmstrip_inertia_active = false;
                    this.filmstrip_velocity = 0.0;
                    this.last_filmstrip_move_at = Instant::now();
                    this.sync_native_hand_cursor();
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        *vp_bounds_sink.lock() = (
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width).max(1.0),
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );

        for idx in visible {
            let entry = self.state.entries[idx].clone();
            let primary = entry.primary_path().to_path_buf();
            let is_active = idx == current;
            let is_pinned_left = self.state.compare.is_some_and(|c| c.left_index == idx);

            let thumb_img = self
                .gallery
                .thumbs
                .get(&primary)
                .map(|(_, h)| Arc::clone(h))
                .or_else(|| self.thumb_images.get(&primary).cloned())
                .or_else(|| {
                    let frame = self.cache.get_thumbnail(&primary)?;
                    let image = frame_to_render_image(&frame);
                    let old = self.thumb_images.insert(primary.clone(), Arc::clone(&image));
                    self.retired_images.retire_opt(old);
                    Some(image)
                });
            if thumb_img.is_none() {
                self.request_visible_filmstrip_thumb(primary.clone(), cx);
            }

            let badge = if entry.is_paired() {
                "R+J".to_owned()
            } else if entry.has_raw() {
                entry.primary_ext_label.clone()
            } else if entry.is_video() {
                if let Some(probe) = lumaview_media::get_cached_probe(&primary) {
                    probe
                        .duration_ms
                        .map(format_short_duration)
                        .unwrap_or_else(|| entry.primary_ext_label.clone())
                } else {
                    if self.video_probes_in_flight.insert(primary.clone()) {
                        let probe_path = primary.clone();
                        let job = cx.background_spawn(async move {
                            let _ = lumaview_media::probe_cached(&probe_path);
                            probe_path
                        });
                        cx.spawn(async move |this, cx| {
                            let finished = job.await;
                            let _ = this.update(cx, |app, cx| {
                                app.video_probes_in_flight.remove(&finished);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    entry.primary_ext_label.clone()
                }
            } else {
                String::new()
            };

            let border_w = if is_active || is_pinned_left { 2.0 } else { 1.0 };
            let inner_mat_pad = if is_active || is_pinned_left { 2.0 } else { 0.0 };
            let border_color = if is_active {
                palette.accent
            } else if is_pinned_left {
                gpui::rgb(0x2EBD59)
            } else {
                palette.border_subtle
            };
            let mat_bg = if palette.is_dark {
                gpui::rgb(0x363A42)
            } else {
                gpui::rgb(0xD8DDE6)
            };

            let left_px = center_offset + FILMSTRIP_PAD_X + idx as f32 * FILMSTRIP_PITCH - scroll_px;
            let entry_for_drag = entry.clone();

            // Restrained Windows 11 Photos double-ring active frame (2px blue ring + 2px neutral mat),
            // seamless on darkroom canvas with zero loud glow or scale-pop jitter!
            let mut tile = div()
                .id(("filmstrip-item", idx))
                .absolute()
                .left(px(left_px))
                .top(px(3.0))
                .w(px(FILMSTRIP_TILE_W))
                .h(px(FILMSTRIP_TILE_H))
                .p(px(inner_mat_pad))
                .rounded(px(5.0))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .bg(if is_active || is_pinned_left {
                    mat_bg
                } else {
                    palette.canvas_bg
                })
                .border(px(border_w))
                .border_color(border_color)
                .cursor_pointer()
                .opacity(if is_active { 1.0 } else { 0.82 })
                .hover({
                    let accent = palette.accent;
                    move |s| s.opacity(1.0).border_color(with_alpha(accent, 0.85))
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                    if *hovered {
                        this.filmstrip_hovered_index = Some(idx);
                    } else if this.filmstrip_hovered_index == Some(idx) {
                        this.filmstrip_hovered_index = None;
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        let x = f32::from(ev.position.x);
                        let y = f32::from(ev.position.y);
                        this.filmstrip_dragging = true;
                        this.filmstrip_drag_origin = Some((x, y));
                        this.filmstrip_drag_scroll_start = this.filmstrip_scroll_x.value();
                        this.filmstrip_drag_intent = FilmstripDragIntent::Undecided;
                        this.filmstrip_drag_entry = Some(entry_for_drag.clone());
                        this.filmstrip_inertia_active = false;
                        this.filmstrip_velocity = 0.0;
                        this.last_filmstrip_move_at = Instant::now();
                        this.sync_native_hand_cursor();
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Only treat as tile selection if user clicked cleanly (not after horizontal panning!)
                    let was_pan = this.filmstrip_drag_intent == FilmstripDragIntent::PanStrip;
                    this.filmstrip_drag_intent = FilmstripDragIntent::Undecided;
                    this.filmstrip_drag_entry = None;
                    if !was_pan && idx != this.state.current_index {
                        this.filmstrip_hovered_index = None;
                        this.navigate_to(idx, false, cx);
                    }
                }));

            if let Some(t_img) = thumb_img {
                let inset = (border_w + inner_mat_pad) * 2.0;
                let inner_w = (FILMSTRIP_TILE_W - inset).max(8.0);
                let inner_h = (FILMSTRIP_TILE_H - inset).max(8.0);
                let size = t_img.size(0);
                let fw = size.width.0.max(1) as f32;
                let fh = size.height.0.max(1) as f32;
                let scale = (inner_w / fw).min(inner_h / fh);
                let (draw_w, draw_h) = ((fw * scale).max(1.0), (fh * scale).max(1.0));
                tile = tile.child(
                    img(Arc::clone(&t_img))
                        .w(px(draw_w))
                        .h(px(draw_h))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Fill),
                );
            } else {
                tile = tile.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(palette.text_muted)
                        .child(entry.primary_ext_label.clone()),
                );
            }

            if !badge.is_empty() {
                tile = tile.child(
                    div()
                        .absolute()
                        .bottom(px(3.0))
                        .right(px(3.0))
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(palette.badge_bg)
                        .text_size(px(9.0))
                        .text_color(palette.badge_text)
                        .child(badge),
                );
            }
            if is_pinned_left {
                tile = tile.child(
                    div()
                        .absolute()
                        .top(px(3.0))
                        .left(px(3.0))
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(gpui::rgb(0x2EBD59))
                        .text_size(px(9.0))
                        .text_color(gpui::rgb(0xFFFFFF))
                        .child("钉选"),
                );
            }
            track = track.child(tile);
        }

        // Left / Right edge page-step affordance buttons when scrolled away from strip ends
        if scrollable && clamped_scroll > 4.0 {
            track = track.child(
                div()
                    .id("filmstrip-page-left")
                    .absolute()
                    .left(px(4.0))
                    .top(px(14.0))
                    .w(px(24.0))
                    .h(px(42.0))
                    .rounded(px(6.0))
                    .bg(with_alpha(palette.surface_elevated, 0.90))
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let h = palette.pill_hover;
                        move |s| s.bg(h)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "向左翻页查看缩略图", None, cx);
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.scroll_filmstrip_by(-(vp_w * 0.72), cx);
                    }))
                    .child(svg_icon(icons::ICON_CHEVRON_LEFT, 14.0, palette.text_primary)),
            );
        }
        if scrollable && clamped_scroll < max_scroll - 4.0 {
            track = track.child(
                div()
                    .id("filmstrip-page-right")
                    .absolute()
                    .right(px(4.0))
                    .top(px(14.0))
                    .w(px(24.0))
                    .h(px(42.0))
                    .rounded(px(6.0))
                    .bg(with_alpha(palette.surface_elevated, 0.90))
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let h = palette.pill_hover;
                        move |s| s.bg(h)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "向右翻页查看缩略图", None, cx);
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.scroll_filmstrip_by(vp_w * 0.72, cx);
                    }))
                    .child(svg_icon(icons::ICON_CHEVRON_RIGHT, 14.0, palette.text_primary)),
            );
        }

        // Seamless Windows 11 Photos strip: merges cleanly into canvas_bg with zero heavy outer tray
        let mut strip_body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .py(px(3.0))
            .opacity(p)
            .child(track);

        // Thin interactive horizontal scrub scrollbar when folder overflows viewport
        if scrollable {
            let (_, sb_w_raw) = *self.filmstrip_scrollbar_bounds.lock();
            let sb_w = sb_w_raw.max((vp_w - 28.0).max(80.0));
            let thumb_frac = (vp_w / content_w.max(1.0)).clamp(0.08, 1.0);
            let thumb_w = (sb_w * thumb_frac).max(34.0).min(sb_w);
            let scroll_ratio = (clamped_scroll / max_scroll.max(1.0)).clamp(0.0, 1.0);
            let thumb_left = scroll_ratio * (sb_w - thumb_w).max(0.0);
            let active_marker_ratio = if total > 1 {
                current as f32 / (total - 1) as f32
            } else {
                0.0
            };
            let active_marker_x = active_marker_ratio * (sb_w - 4.0).max(0.0);

            strip_body = strip_body.child(
                div()
                    .id("filmstrip-scrollbar")
                    .mx(px(14.0))
                    .mt(px(3.0))
                    .h(px(12.0))
                    .relative()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.filmstrip_scrollbar_dragging = true;
                            this.apply_filmstrip_scrollbar_scrub(f32::from(ev.position.x), cx);
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _window, _cx| {
                                *sb_bounds_sink.lock() = (
                                    f32::from(bounds.origin.x),
                                    f32::from(bounds.size.width).max(1.0),
                                );
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    // Base groove
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded_full()
                            .bg(palette.slider_track),
                    )
                    // Draggable scrollbar thumb
                    .child(
                        div()
                            .absolute()
                            .left(px(thumb_left))
                            .w(px(thumb_w))
                            .h(px(6.0))
                            .rounded_full()
                            .bg(with_alpha(palette.text_secondary, 0.68)),
                    )
                    // Active photo index tick mark rendered cleanly ABOVE thumb for crisp contrast
                    .child(
                        div()
                            .absolute()
                            .left(px(active_marker_x))
                            .w(px(4.0))
                            .h(px(7.0))
                            .rounded_full()
                            .bg(palette.accent),
                    ),
            );
        }

        let hover_bg = palette.pill_hover;
        let hover_border = with_alpha(palette.accent, 0.55);
        let expand_gallery_btn = div()
            .id("filmstrip-expand-gallery")
            .flex_shrink_0()
            .w(px(52.0))
            .h(px(FILMSTRIP_TILE_H))
            .mb(px(if scrollable { 16.0 } else { 3.0 }))
            .rounded(px(8.0))
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .cursor_pointer()
            .opacity(p)
            .hover(move |s| s.bg(hover_bg).border_color(hover_border))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_hover(cx.listener(|this, hovered, _, cx| {
                this.set_hover_tooltip(*hovered, "展开完整图库网格", Some("G"), cx);
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.return_to_gallery(cx);
            }))
            .child(svg_icon(icons::ICON_GRID, 14.5, palette.accent))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child("图库"),
            );

        div()
            .id("filmstrip-dock")
            .h(px(height))
            .w_full()
            .flex_shrink_0()
            .px(px(6.0))
            .pb(px(4.0))
            .pt(px(slide_y))
            .overflow_hidden()
            .flex()
            .items_end()
            .gap(px(6.0))
            .bg(palette.canvas_bg)
            .child(strip_body)
            .child(expand_gallery_btn)
    }
}
