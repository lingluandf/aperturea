//! Main GPU image canvas with zero-mosaic dual-path display, 120Hz spring zoom/pan/flip/rotate,
//! 2-Up Pin-Left/Browse-Right synchronized compare, Focus Peaking/Clipping overlays, and drag-out copy.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, RenderImage,
    ScrollDelta, ScrollEvent, canvas, div, img, px,
};
use lumaview_core::state::ComparePane;
use lumaview_platform_win::display::open_ms_store_hevc_page;

use crate::app::{ActiveMenu, LumaViewApp, RenderedPhoto, decode_source_badge, format_video_clock};
use crate::components::button::{
    icon_button, icon_button_disabled, pill_button, primary_button, svg_icon,
};
use crate::components::status::{
    empty_state_card, error_state_card, loading_state_card, retry_button,
};
use crate::icons;
use crate::interaction::{
    exceeds_drag_threshold, normalize_wheel_lines_to_notches, normalize_wheel_pixels_to_notches,
    video_track_x_to_timestamp_ms,
};
use crate::theme::{ThemePalette, with_alpha};

fn loading_preview_fit_size(
    tex_w: f32,
    tex_h: f32,
    avail_w: f32,
    avail_h: f32,
) -> (f32, f32) {
    let tw = tex_w.max(1.0);
    let th = tex_h.max(1.0);
    let mut scale = (avail_w / tw).min(avail_h / th);
    if tw < 250.0 && th < 250.0 {
        scale = scale.min(1.0);
    }
    ((tw * scale).max(8.0), (th * scale).max(8.0))
}

fn point_in_single_photo_window_rect(
    point: (f32, f32),
    canvas_origin: (f32, f32),
    canvas_size: (f32, f32),
    photo_size: (f32, f32),
    pan: (f32, f32),
) -> bool {
    let left = canvas_origin.0 + (canvas_size.0 - photo_size.0) * 0.5 + pan.0;
    let top = canvas_origin.1 + (canvas_size.1 - photo_size.1) * 0.5 + pan.1;
    point.0 >= left
        && point.0 <= left + photo_size.0
        && point.1 >= top
        && point.1 <= top + photo_size.1
}

impl LumaViewApp {
    /// Returns true only when a left-drag begins inside the currently rendered single photo
    /// in window coordinates (accounting for the unified titlebar, card inset, and optional sidebar).
    /// Empty canvas background stays idle and does not start an outbound file drag.
    fn pointer_over_single_photo(&self, x: f32, y: f32) -> bool {
        if self.state.compare.is_some() {
            return false;
        }
        let Some(photo) = self.current_photo.as_ref() else {
            return false;
        };
        let (photo_size, pan) = self.single_photo_layout(photo);
        point_in_single_photo_window_rect(
            (x, y),
            self.canvas_origin,
            self.canvas_size,
            photo_size,
            pan,
        )
    }

    pub(crate) fn render_canvas(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tiles = self.render_zoom_tiles(cx);
        let mut root = div()
            .id("main-canvas")
            .flex_1()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(palette.canvas_bg)
            .flex()
            .items_center()
            .justify_center()
            // Reference-grade cursor-anchored wheel & Precision Touchpad zoom (images only)
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _window, cx| {
                if this.current_video_path().is_some() || this.has_blocking_overlay() {
                    return;
                }
                let (notches, immediate) = match ev.delta {
                    // Use smooth log-zoom spring for all wheel line ticks (both discrete notches
                    // and smooth high-res mice); only direct pixel streams (Precision Touchpad) track 1:1.
                    ScrollDelta::Lines(p) => (normalize_wheel_lines_to_notches(p.y), false),
                    ScrollDelta::Pixels(p) => {
                        (normalize_wheel_pixels_to_notches(f32::from(p.y)), true)
                    }
                };
                if notches.abs() > 0.0005 {
                    this.handle_wheel_zoom(
                        notches,
                        (f32::from(ev.position.x), f32::from(ev.position.y)),
                        immediate,
                        cx,
                    );
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    if this.has_blocking_overlay() {
                        return;
                    }
                    this.active_tooltip = None;
                    if this.menu_presence.is_open() {
                        this.close_menus(cx);
                    }
                    let x = f32::from(ev.position.x);
                    let y = f32::from(ev.position.y);
                    if this.adjustment.wb_eyedropper_active && this.current_video_path().is_none() {
                        this.sample_wb_eyedropper_at(x, y, cx);
                        return;
                    }
                    let now = std::time::Instant::now();
                    let is_double_click = this.double_click_tracker.on_mouse_down(now, (x, y));

                    // Video canvas: double-click toggles Fullscreen; press+drag >= 8px copies video
                    // file via Windows OLE drag; clean single-click (MouseUp) toggles Play/Pause!
                    if this.current_video_path().is_some() {
                        this.note_video_activity();
                        if is_double_click {
                            this.canvas_dragging = false;
                            this.drag_origin = None;
                            this.video_click_pending = false;
                            window.toggle_fullscreen();
                            this.is_fullscreen = !this.is_fullscreen;
                            cx.notify();
                        } else if this.pointer_over_single_photo(x, y) {
                            this.canvas_dragging = true;
                            this.drag_origin = Some((x, y));
                            this.drag_out_dispatched = false;
                            this.video_click_pending = true;
                        }
                        return;
                    }
                    if is_double_click {
                        this.canvas_dragging = false;
                        this.drag_origin = None;
                        if this.active_entry().is_none() {
                            return;
                        }
                        let fit = this.compute_fit_zoom();
                        let at_fit =
                            this.zoom_fit_mode || (this.target_zoom() - fit).abs() <= fit * 0.05;
                        if at_fit {
                            this.zoom_to_actual_at_cursor((x, y), cx);
                        } else {
                            this.zoom_to_fit(cx);
                        }
                        return;
                    }
                    let can_pan = this.can_pan_current_photo();
                    this.canvas_dragging = can_pan || this.pointer_over_single_photo(x, y);
                    this.pan_drag_engaged = false;
                    this.pan_drag_total_travel = 0.0;
                    this.drag_out_dispatched = false;
                    this.drag_origin = this.canvas_dragging.then_some((x, y));
                    // Catch-to-stop any active flick coasting on press, but keep an in-flight
                    // zoom_pan_link intact until pointer travel passes the 4px pan dead-zone
                    // so Click 1 of a double-click never shoves or breaks an active zoom glide.
                    if can_pan && this.pan_inertia_active {
                        this.pan_inertia_active = false;
                        this.pan_samples.clear();
                        let px_now = this.pan_x.value();
                        let py_now = this.pan_y.value();
                        this.pan_x.snap_to(px_now);
                        this.pan_y.snap_to(py_now);
                    }
                    this.drag_pan_start = (this.pan_x.value(), this.pan_y.value());
                    this.pan_velocity = (0.0, 0.0);
                    this.last_pan_move_at = std::time::Instant::now();
                    this.sync_native_hand_cursor();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                    if this.has_blocking_overlay()
                        || this.active_entry().is_none()
                        || this.current_video_path().is_some()
                    {
                        return;
                    }
                    if this.zoom_fit_mode {
                        this.zoom_to_actual_at_cursor(
                            (f32::from(ev.position.x), f32::from(ev.position.y)),
                            cx,
                        );
                    } else {
                        this.zoom_to_fit(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                    if this.has_blocking_overlay() {
                        return;
                    }
                    this.double_click_tracker.reset();
                    // Never open a dead photo context menu on an empty welcome canvas.
                    if this.active_entry().is_none() {
                        return;
                    }
                    this.context_menu_pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.open_menu(ActiveMenu::ContextMenu, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                let x = f32::from(ev.position.x);
                let y = f32::from(ev.position.y);
                this.pointer_pos = (x, y);

                if this.canvas_dragging
                    && let Some((ox, oy)) = this.drag_origin
                {
                    let allow_drag_out = this.state.compare.is_none()
                        && (this.current_video_path().is_some()
                            || this.is_unzoomed()
                            || (ev.modifiers.alt && this.pointer_over_single_photo(ox, oy)));
                    if allow_drag_out
                        && !this.drag_out_dispatched
                        && exceeds_drag_threshold((ox, oy), (x, y))
                    {
                        this.double_click_tracker.reset();
                        this.video_click_pending = false;
                        this.drag_out_dispatched = true;
                        this.canvas_dragging = false;
                        if let Some(entry) = this.active_entry().cloned() {
                            this.trigger_drag_out_for_entry(&entry, cx);
                        }
                    }
                    // Zoomed panning is applied once in root's global on_mouse_move so it never fires twice.
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    let was_panning = this.canvas_dragging
                        && this.pan_drag_engaged
                        && this.can_pan_current_photo();
                    let was_video_click =
                        this.video_click_pending && !this.drag_out_dispatched && this.current_video_path().is_some();
                    this.video_click_pending = false;
                    this.double_click_tracker.on_mouse_up(std::time::Instant::now());
                    this.canvas_dragging = false;
                    this.drag_origin = None;
                    this.pending_drag_out = None;
                    this.slider_dragging = false;
                    this.slider_drag_engaged = false;
                    if was_video_click {
                        this.toggle_video_playback_with_osd(cx);
                    }
                    if was_panning {
                        this.finish_pan_drag(cx);
                    }
                    this.pan_drag_engaged = false;
                    this.pan_drag_total_travel = 0.0;
                    if this.video_player.is_scrubbing() {
                        this.video_player.end_scrub();
                        cx.notify();
                    }
                    this.sync_native_hand_cursor();
                }),
            );

        // Main content: Empty welcome, Error banner, 2-Up Compare, or Single Hero Photo
        if self.state.entries.is_empty() {
            if !self.first_run_presence.is_open() {
                root = root.child(self.render_empty_state(palette, cx));
            }
        } else if let Some((err, missing_hevc)) = &self.last_decode_error {
            let err_msg = err.clone();
            let hevc_flag = *missing_hevc;
            let title = if self.current_video_path().is_some() {
                "视频帧加载失败"
            } else {
                "图像解码失败"
            };
            root = root.child(
                error_state_card(title, err_msg, palette).child(
                    div()
                        .mt(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            retry_button("btn-retry-media", "重新加载", palette).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.retry_current_media(cx);
                                }),
                            ),
                        )
                        .when(hevc_flag, |el| {
                            el.child(
                                pill_button(
                                    "btn-install-hevc",
                                    "前往微软商店安装 HEVC 视频扩展",
                                    None,
                                    None,
                                    true,
                                    palette,
                                )
                                .on_click(|_, _, _| {
                                    let _ = open_ms_store_hevc_page();
                                }),
                            )
                        }),
                ),
            );
        } else if let Some(cmp) = self.state.compare {
            root = root.child(self.render_compare_2up(cmp.focused, palette, cx));
        } else if let Some(photo) = &self.current_photo {
            root = root.child(self.render_single_photo(photo, palette, tiles, cx));
        } else {
            // Keep a current-photo loading surface mounted from frame one. If its thumbnail
            // is ready, render it. Otherwise render the loading card while the thumbnail job
            // completes. This path never falls back to the previous photo or a black canvas.
            let cw = (self.canvas_size.0 - 24.0).max(100.0);
            let ch = (self.canvas_size.1 - 16.0).max(100.0);
            root = root.child(self.render_loading_preview(palette, cw, ch));
        }

        // Floating edge Prev/Next animated pills (only when multiple items exist)
        if self.state.entries.len() > 1 && self.left_arrow_hover.should_render() {
            let p = self.left_arrow_hover.progress();
            root = root.child(
                div()
                    .id("canvas-prev-arrow")
                    .absolute()
                    .left(px(14.0 - (1.0 - p) * 14.0))
                    .top_1_2()
                    .mt(px(-24.0))
                    .w(px(40.0))
                    .h(px(48.0))
                    .rounded(px(10.0))
                    .bg(with_alpha(palette.surface_elevated, 0.84))
                    .border_1()
                    .border_color(with_alpha(palette.border, 0.8))
                    .opacity(p)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let h = palette.pill_hover;
                        move |s| s.bg(h)
                    })
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "上一张", Some("←"), cx);
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.step_image(-1, cx)))
                    .child(svg_icon(icons::ICON_CHEVRON_LEFT, 20.0, palette.text_primary)),
            );
        }

        if self.state.entries.len() > 1 && self.right_arrow_hover.should_render() {
            let p = self.right_arrow_hover.progress();
            root = root.child(
                div()
                    .id("canvas-next-arrow")
                    .absolute()
                    .right(px(14.0 - (1.0 - p) * 14.0))
                    .top_1_2()
                    .mt(px(-24.0))
                    .w(px(40.0))
                    .h(px(48.0))
                    .rounded(px(10.0))
                    .bg(with_alpha(palette.surface_elevated, 0.84))
                    .border_1()
                    .border_color(with_alpha(palette.border, 0.8))
                    .opacity(p)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let h = palette.pill_hover;
                        move |s| s.bg(h)
                    })
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "下一张", Some("→"), cx);
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.step_image(1, cx)))
                    .child(svg_icon(icons::ICON_CHEVRON_RIGHT, 20.0, palette.text_primary)),
            );
        }

        // Eyedropper active guide pill
        if self.adjustment.wb_eyedropper_active && self.current_video_path().is_none() {
            root = root.child(
                div()
                    .id("wb-eyedropper-banner")
                    .absolute()
                    .top(px(12.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(with_alpha(palette.surface_elevated, 0.94))
                    .border_1()
                    .border_color(palette.accent)
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(svg_icon(icons::ICON_EYEDROPPER, 14.0, palette.accent))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_primary)
                            .child("灰点白平衡吸管：点击画面中性灰或白色区域校准（Esc 退出）"),
                    ),
            );
        }

        root
    }

    fn render_loading_preview(
        &self,
        palette: &ThemePalette,
        avail_w: f32,
        avail_h: f32,
    ) -> impl IntoElement {
        let preview = self.loading_preview.clone();
        let has_preview = preview.is_some();
        let label = if has_preview {
            "预览 · 正在加载高清图"
        } else {
            "正在快速生成缩略图…"
        };
        let filename = self
            .active_layer_display_info()
            .map(|(name, _, _)| name)
            .unwrap_or_default();
        let hide_for_transition = self.is_gallery_transition_active();
        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .when(hide_for_transition, |el| el.opacity(0.0))
            .when_some(preview, |el, texture| {
                let sz = texture.size(0);
                let (draw_w, draw_h) = loading_preview_fit_size(
                    sz.width.0 as f32,
                    sz.height.0 as f32,
                    avail_w,
                    avail_h,
                );
                el.child(
                    img(texture)
                        .w(px(draw_w))
                        .h(px(draw_h))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Fill),
                )
            })
            .when(!has_preview, |el| {
                let title = if filename.is_empty() {
                    "正在加载媒体".to_string()
                } else {
                    filename
                };
                el.child(loading_state_card(
                    title,
                    "正在快速生成当前照片预览…",
                    palette,
                ))
            })
            .when(has_preview, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .right(px(14.0))
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(palette.badge_bg)
                        .text_size(px(12.0))
                        .text_color(palette.badge_text)
                        .child(label),
                )
            })
    }

    fn render_single_photo(
        &self,
        photo: &RenderedPhoto,
        palette: &ThemePalette,
        tiles: Vec<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ((disp_w, disp_h), (ox, oy)) = self.single_photo_layout(photo);

        let source_tag = {
            let raw_tag = decode_source_badge(photo.display_frame.source);
            if !raw_tag.is_empty() {
                raw_tag
            } else if self
                .state
                .current_entry()
                .is_some_and(|e| e.is_paired())
            {
                "JPG 成品"
            } else {
                ""
            }
        };

        let dpi = self.display_scale_factor.max(1.0);
        let photo_left = crate::app::zoom::snap_to_device_px(
            (self.canvas_size.0 - disp_w) * 0.5 + ox,
            dpi,
        );
        let photo_top = crate::app::zoom::snap_to_device_px(
            (self.canvas_size.1 - disp_h) * 0.5 + oy,
            dpi,
        );

        let is_video = self.current_video_path().is_some();
        let center_osd = is_video
            .then_some(self.video_center_osd)
            .flatten()
            .and_then(|(ic, since)| {
                let elapsed = since.elapsed().as_secs_f32();
                (elapsed < 0.45).then(|| (ic, (1.0 - elapsed / 0.45).clamp(0.0, 1.0)))
            });

        let hide_for_transition = self.is_gallery_transition_active();
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            // Active crisp GPU photo frame (hidden during the shared-element spring flight
            // so the flying overlay is the sole rendered instance — zero double-image flash!)
            .child(
                div()
                    .absolute()
                    .left(px(photo_left))
                    .top(px(photo_top))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .when(hide_for_transition, |el| el.opacity(0.0))
                    .when(tiles.is_empty() || !photo.has_alpha, |el| el.child(
                        img(Arc::clone(&photo.render_image))
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .object_fit(ObjectFit::Fill),
                    ))
                    .children(tiles)
                    .when_some(photo.overlay_image.clone(), |el, ov: Arc<RenderImage>| {
                        el.child(
                            img(ov)
                                .absolute()
                                .inset_0()
                                .w(px(disp_w))
                                .h(px(disp_h))
                                .object_fit(ObjectFit::Fill),
                        )
                    }),
            )
            // Clickable floating decode-mode badge (JPG 成品 / 内嵌预览 / 真 RAW) in top-left
            .when(!source_tag.is_empty() && !is_video, |el| {
                el.child(
                    div()
                        .id("canvas-source-badge")
                        .absolute()
                        .top(px(12.0))
                        .left(px(14.0))
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(palette.badge_bg)
                        .border_1()
                        .border_color(rgba_white_subtle())
                        .text_size(px(11.5))
                        .text_color(palette.badge_text)
                        .cursor_pointer()
                        .hover({
                            let acc = palette.accent;
                            move |s| s.border_color(acc)
                        })
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "点击切换 JPG / RAW 预览层", Some("Space"), cx);
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cycle_active_layer(cx);
                        }))
                        .child(source_tag),
                )
            })
            // Subtle centered Play/Pause flash OSD when clicking video canvas
            .when_some(center_osd, |el, (ic, alpha)| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(64.0))
                                .rounded_full()
                                .bg(with_alpha(gpui::rgb(0x101318), 0.72))
                                .border_1()
                                .border_color(with_alpha(gpui::rgb(0xFFFFFF), 0.25))
                                .opacity(alpha)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(svg_icon(ic, 28.0, gpui::rgb(0xFFFFFF))),
                        ),
                )
            })
            .when(is_video && self.video_hud_presence.should_render(), |el| {
                let hud_p = self.video_hud_presence.progress();
                let hud_slide = (1.0 - hud_p) * 14.0;
                let pos_ms = self.video_player.position_ms();
                let dur_opt = self.video_player.duration_ms();
                let duration = dur_opt.unwrap_or(1).max(1);
                let progress = (pos_ms as f32 / duration as f32).clamp(0.0, 1.0);
                let (_, painted_track_w) = *self.video_track_bounds.lock();
                let track_w = painted_track_w.max(24.0);
                let thumb_x = (track_w - 14.0).max(0.0) * progress;
                let bounds_sink = Arc::clone(&self.video_track_bounds);
                let playing = self.video_player.is_playing();
                let ended = self.video_player.is_ended();
                let muted = self.video_player.is_muted();
                let has_audio = self.video_player.has_audio();
                let hover_ratio = self.video_hover_ratio;
                let track_h = if hover_ratio.is_some() || self.video_player.is_scrubbing() {
                    7.0
                } else {
                    5.0
                };

                el.child(
                    div()
                        .id("video-controls")
                        .absolute()
                        .left(px(20.0))
                        .right(px(20.0))
                        .bottom(px(14.0 - hud_slide))
                        .h(px(44.0))
                        .px(px(12.0))
                        .rounded(px(11.0))
                        .bg(with_alpha(palette.surface_elevated, 0.92 * hud_p))
                        .border_1()
                        .border_color(with_alpha(palette.border, 0.85 * hud_p))
                        .shadow_md()
                        .opacity(hud_p)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                            this.video_hud_hovered = *hovered;
                            if *hovered {
                                this.note_video_activity();
                            } else {
                                this.video_hover_ratio = None;
                            }
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            icon_button(
                                "video-play-toggle",
                                if playing {
                                    icons::ICON_PAUSE
                                } else {
                                    icons::ICON_PLAY
                                },
                                playing,
                                palette,
                            )
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                this.set_hover_tooltip_id(
                                    "video-play-toggle",
                                    *hovered,
                                    if playing {
                                        "暂停播放"
                                    } else if ended {
                                        "重新播放"
                                    } else {
                                        "开始播放"
                                    },
                                    Some("Space"),
                                    cx,
                                );
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_video_playback(cx);
                                let now_playing = this.video_player.is_playing();
                                this.set_hover_tooltip_id(
                                    "video-play-toggle",
                                    true,
                                    if now_playing { "暂停播放" } else { "开始播放" },
                                    Some("Space"),
                                    cx,
                                );
                            })),
                        )
                        .child(
                            pill_button("video-back-10s", "-10s", None, None, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    this.set_hover_tooltip(*hovered, "快退 10 秒", Some("↓"), cx);
                                }))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.seek_video_by(-10_000, cx);
                                })),
                        )
                        .child(
                            pill_button("video-fwd-10s", "+10s", None, None, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    this.set_hover_tooltip(*hovered, "快进 10 秒", Some("↑"), cx);
                                }))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.seek_video_by(10_000, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("video-progress-track")
                                .flex_1()
                                .h(px(26.0))
                                .mx(px(4.0))
                                .relative()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                    let (left, width) = *this.video_track_bounds.lock();
                                    let r = ((f32::from(ev.position.x) - left) / width.max(1.0))
                                        .clamp(0.0, 1.0);
                                    this.video_hover_ratio = Some(r);
                                    this.note_video_activity();
                                    cx.notify();
                                }))
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    if !*hovered {
                                        this.video_hover_ratio = None;
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.note_video_activity();
                                        if let Some(dur) = this.video_player.duration_ms() {
                                            let (left, width) = *this.video_track_bounds.lock();
                                            let target_ms = video_track_x_to_timestamp_ms(
                                                f32::from(ev.position.x),
                                                left,
                                                width,
                                                dur,
                                            );
                                            this.video_player.begin_scrub(target_ms);
                                            let _ = this.poll_video_playback(cx);
                                            cx.notify();
                                        }
                                    }),
                                )
                                .child(
                                    canvas(
                                        move |bounds, _window, _cx| {
                                            *bounds_sink.lock() = (
                                                f32::from(bounds.origin.x),
                                                f32::from(bounds.size.width).max(1.0),
                                            );
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                                // Floating hover timestamp preview pill above scrub track
                                .when_some(hover_ratio.filter(|_| dur_opt.is_some()), |t_el, ratio| {
                                    let hover_ms = ((duration as f64) * (ratio as f64)).round() as u64;
                                    let pill_x = (ratio * track_w - 24.0).clamp(0.0, (track_w - 48.0).max(0.0));
                                    t_el.child(
                                        div()
                                            .absolute()
                                            .left(px(pill_x))
                                            .bottom(px(40.0))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .bg(palette.badge_bg)
                                            .border_1()
                                            .border_color(palette.border)
                                            .text_size(px(11.0))
                                            .text_color(palette.badge_text)
                                            .child(format_video_clock(hover_ms)),
                                    )
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(track_h))
                                        .rounded_full()
                                        .bg(palette.slider_track),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .w(px(thumb_x + 7.0))
                                        .h(px(track_h))
                                        .rounded_full()
                                        .bg(palette.accent),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(thumb_x))
                                        .size(px(14.0))
                                        .rounded_full()
                                        .bg(palette.accent)
                                        .border_2()
                                        .border_color(palette.accent_glow),
                                ),
                        )
                        .child(
                            div()
                                .min_w(px(88.0))
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .flex()
                                .justify_end()
                                .child(format!(
                                    "{} / {}",
                                    format_video_clock(pos_ms),
                                    dur_opt
                                        .map(format_video_clock)
                                        .unwrap_or_else(|| "--:--".into())
                                )),
                        )
                        .child(
                            icon_button_disabled(
                                "video-mute-toggle",
                                if muted || !has_audio {
                                    icons::ICON_VOLUME_MUTE
                                } else {
                                    icons::ICON_VOLUME
                                },
                                muted && has_audio,
                                !has_audio,
                                palette,
                            )
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                this.set_hover_tooltip_id(
                                    "video-mute-toggle",
                                    *hovered,
                                    if !has_audio {
                                        "此视频无音轨"
                                    } else if muted {
                                        "取消静音"
                                    } else {
                                        "静音"
                                    },
                                    has_audio.then_some("M"),
                                    cx,
                                );
                            }))
                            .when(has_audio, |b| {
                                b.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_video_mute(cx);
                                        let now_muted = this.video_player.is_muted();
                                        this.set_hover_tooltip_id(
                                            "video-mute-toggle",
                                            true,
                                            if now_muted { "取消静音" } else { "静音" },
                                            Some("M"),
                                            cx,
                                        );
                                    }))
                            }),
                        ),
                )
            })
    }

    fn render_compare_2up(
        &self,
        focused: ComparePane,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pane_w = ((self.canvas_size.0 - 20.0) * 0.5).max(120.0);
        // Reserve top 48px band for filename pills & centered Swap/Exit action bar so photos never clip behind badges!
        let pane_h = (self.canvas_size.1 - 62.0).max(120.0);
        let shared_zoom_fit = self.zoom_fit_mode && !self.zoom_fit_animating;
        let shared_zoom = self.effective_zoom();
        let shared_ox = self.pan_x.value();
        let shared_oy = self.pan_y.value();

        let render_pane = |id: &'static str,
                           label: String,
                           photo: Option<&RenderedPhoto>,
                           is_focused: bool,
                           badge_right_aligned: bool,
                           sharpness: Option<f32>| {
            div()
                .id(id)
                .flex_1()
                .h_full()
                .pt(px(44.0))
                .pb(px(6.0))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .border_2()
                .border_color(if is_focused {
                    palette.accent
                } else {
                    palette.border_subtle
                })
                .when(
                    badge_right_aligned
                        && photo.is_none()
                        && (self.loading_preview.is_some() || self.loading_visible),
                    |el| el.child(self.render_loading_preview(palette, pane_w, pane_h)),
                )
                .when_some(photo, |el, p| {
                    let dpi = self.display_scale_factor.max(1.0);
                    let iw = p.display_frame.width.max(1) as f32;
                    let ih = p.display_frame.height.max(1) as f32;
                    let pane_fit = ((pane_w * dpi) / iw).min((pane_h * dpi) / ih).min(1.0);
                    let z = if shared_zoom_fit {
                        pane_fit
                    } else {
                        shared_zoom
                    };
                    let dw = (iw * z / dpi).max(8.0);
                    let dh = (ih * z / dpi).max(8.0);
                    let pane_box_w = ((self.canvas_size.0 - 16.0) * 0.5).max(120.0);
                    let pane_left = (pane_box_w - dw) * 0.5 + shared_ox;
                    let pane_top = 44.0 + (pane_h - dh) * 0.5 + shared_oy;
                    el.child(
                        div()
                            .absolute()
                            .left(px(pane_left))
                            .top(px(pane_top))
                            .w(px(dw))
                            .h(px(dh))
                            .child(
                                img(Arc::clone(&p.render_image))
                                    .w(px(dw))
                                    .h(px(dh))
                                    .object_fit(ObjectFit::Fill),
                            )
                            .when_some(p.overlay_image.clone(), |ov_el, ov: Arc<RenderImage>| {
                                ov_el.child(
                                    img(ov)
                                        .absolute()
                                        .inset_0()
                                        .w(px(dw))
                                        .h(px(dh))
                                        .object_fit(ObjectFit::Fill),
                                )
                            }),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .top(px(8.0))
                        .when(!badge_right_aligned, |el| el.left(px(10.0)))
                        .when(badge_right_aligned, |el| el.right(px(10.0)))
                        .max_w(px(230.0))
                        .overflow_hidden()
                        .truncate()
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(palette.badge_bg)
                        .border_1()
                        .border_color(if is_focused {
                            palette.accent
                        } else {
                            palette.border_subtle
                        })
                        .text_size(px(11.5))
                        .text_color(palette.badge_text)
                        .child(match sharpness {
                            Some(s) => format!("{label} · 锐度 {s:.1}"),
                            None => label,
                        }),
                )
        };

        let left_name = self
            .state
            .compare
            .and_then(|c| self.state.entries.get(c.left_index))
            .map(|e| format!("左 · 钉选 · {}", e.display_name()))
            .unwrap_or_else(|| "左 · 钉选".into());
        let right_name = self
            .state
            .compare
            .and_then(|c| self.state.entries.get(c.right_index))
            .map(|e| format!("右 · 候选 · {}", e.display_name()))
            .unwrap_or_else(|| "右 · 候选".into());

        div()
            .size_full()
            .relative()
            .flex()
            .gap(px(4.0))
            .p(px(4.0))
            .child(
                render_pane(
                    "compare-left",
                    left_name,
                    self.compare_left_photo.as_ref(),
                    focused == ComparePane::Left,
                    false,
                    self.compare_left_metadata.as_ref().map(|m| m.sharpness),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(c) = &mut this.state.compare {
                        c.focused = ComparePane::Left;
                        cx.notify();
                    }
                })),
            )
            .child(
                render_pane(
                    "compare-right",
                    right_name,
                    self.current_photo.as_ref(),
                    focused == ComparePane::Right,
                    true,
                    self.current_metadata.as_ref().map(|m| m.sharpness),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(c) = &mut this.state.compare {
                        c.focused = ComparePane::Right;
                        cx.notify();
                    }
                })),
            )
            // Floating 2-Up action bar at top-center (cleanly between top-left & top-right badges!)
            .child(
                div()
                    .absolute()
                    .top(px(6.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(8.0))
                            .bg(palette.surface_elevated)
                            .border_1()
                            .border_color(palette.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                pill_button("btn-2up-swap", "交换左右", None, None, false, palette)
                                    .on_hover(cx.listener(|this, hovered, _, cx| {
                                        this.set_hover_tooltip(*hovered, "互换左右对比照片位置", None, cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.swap_compare_panes(cx);
                                    })),
                            )
                            .child(
                                pill_button("btn-2up-exit", "退出对比", None, None, false, palette)
                                    .on_hover(cx.listener(|this, hovered, _, cx| {
                                        this.set_hover_tooltip(*hovered, "退出双图对比模式", Some("C"), cx);
                                    }))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_compare_2up(cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_empty_state(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        empty_state_card(
            icons::ICON_IMAGE_DIM,
            "Aperturea 极速相机 RAW 与图库查看器",
            "直接拖拽图片、相机 RAW、视频或文件夹到此处即可查看",
            palette,
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .justify_center()
                .gap(px(10.0))
                .mt(px(6.0))
                .child(
                    primary_button(
                        "empty-open-folder",
                        "打开文件夹 (图库)",
                        Some(icons::ICON_FOLDER_OPEN),
                        palette,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.open_folder_picker(cx))),
                )
                .child(
                    pill_button(
                        "empty-open-file",
                        "打开单张图片 (Ctrl+O)",
                        Some(icons::ICON_IMAGE_DIM),
                        None,
                        false,
                        palette,
                    )
                    .h(px(32.0))
                    .on_click(cx.listener(|this, _, _, cx| this.open_file_picker(cx))),
                )
                .child(
                    pill_button(
                        "empty-settings",
                        "偏好设置",
                        Some(icons::ICON_SETTINGS),
                        None,
                        false,
                        palette,
                    )
                    .h(px(32.0))
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings_modal(cx))),
                ),
        )
    }
}

fn rgba_white_subtle() -> gpui::Rgba {
    gpui::rgba(0xFFFFFF2A)
}

#[cfg(test)]
mod tests {
    use super::{loading_preview_fit_size, point_in_single_photo_window_rect};

    #[test]
    fn single_photo_hit_rect_accounts_for_unified_canvas_origin() {
        // Unified card canvas starts at (7, 51) with size 1266x640; centered 600x600 photo sits at
        // x in [340, 940], y in [51 + 20, 51 + 620] = [71, 671].
        let origin = (7.0, 51.0);
        let canvas = (1266.0, 640.0);
        let photo = (600.0, 600.0);
        let pan = (0.0, 0.0);

        // Inside titlebar above photo -> must NOT hit
        assert!(!point_in_single_photo_window_rect((640.0, 44.0), origin, canvas, photo, pan));
        // Inside empty top margin of canvas (y = 60) -> must NOT hit
        assert!(!point_in_single_photo_window_rect((640.0, 60.0), origin, canvas, photo, pan));
        // Inside bottom of photo (y = 660) -> MUST hit
        assert!(point_in_single_photo_window_rect((640.0, 660.0), origin, canvas, photo, pan));
        // Inside empty left/right dark margins -> must NOT hit
        assert!(!point_in_single_photo_window_rect((200.0, 360.0), origin, canvas, photo, pan));
        assert!(!point_in_single_photo_window_rect((1080.0, 360.0), origin, canvas, photo, pan));

        // With 212px sidebar open (origin.x = 219.0), left edge shifts right cleanly by 212px
        let sb_origin = (219.0, 51.0);
        assert!(!point_in_single_photo_window_rect((400.0, 360.0), sb_origin, (1054.0, 640.0), photo, pan));
        assert!(point_in_single_photo_window_rect((500.0, 360.0), sb_origin, (1054.0, 640.0), photo, pan));
    }

    #[test]
    fn loading_preview_fits_portrait_and_landscape_and_caps_tiny_icons() {
        // Portrait 170x256 thumbnail inside 1200x600 canvas -> fills height 600 with exact ratio
        let (pw, ph) = loading_preview_fit_size(170.0, 256.0, 1200.0, 600.0);
        assert!((ph - 600.0).abs() < 0.5);
        assert!((pw - 398.4375).abs() < 0.5);

        // Tiny 64x64 icon stays at 1:1 instead of blowing up to 600x600
        let (iw, ih) = loading_preview_fit_size(64.0, 64.0, 1200.0, 600.0);
        assert!((iw - 64.0).abs() < 0.5);
        assert!((ih - 64.0).abs() < 0.5);
    }
}
