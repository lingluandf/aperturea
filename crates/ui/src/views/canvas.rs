//! Main GPU image canvas with zero-mosaic dual-path display, 120Hz spring zoom/pan/flip/rotate,
//! 2-Up Pin-Left/Browse-Right synchronized compare, Focus Peaking/Clipping overlays, and drag-out copy.

use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, RenderImage,
    ScrollDelta, ScrollEvent, div, img, px,
};
use lumaview_core::state::ComparePane;
use lumaview_platform_win::display::open_ms_store_hevc_page;

use crate::app::{ActiveMenu, LumaViewApp, RenderedPhoto, decode_source_badge};
use crate::components::button::{pill_button, svg_icon};
use crate::icons;
use crate::interaction::exceeds_drag_threshold;
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_canvas(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
            // Scroll wheel zooms smoothly anchored to mouse cursor with interruptible spring physics
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _window, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 48.0,
                };
                if dy.abs() > 0.001 {
                    let cur = this.effective_zoom();
                    let factor = if dy > 0.0 { 1.15 } else { 1.0 / 1.15 };
                    this.set_zoom_at_cursor(
                        cur * factor,
                        (f32::from(ev.position.x), f32::from(ev.position.y)),
                        cx,
                    );
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                    if this.menu_presence.is_open() {
                        this.close_menus(cx);
                    }
                    if ev.click_count == 2 {
                        if this.zoom_fit_mode {
                            this.zoom_to_actual(cx);
                        } else {
                            this.zoom_to_fit(cx);
                        }
                        return;
                    }
                    this.canvas_dragging = true;
                    this.drag_out_dispatched = false;
                    this.drag_origin = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                    this.drag_pan_start = (this.pan_x.value(), this.pan_y.value());
                    this.pan_velocity = (0.0, 0.0);
                    this.last_pan_move_at = std::time::Instant::now();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _ev, _window, cx| {
                    if this.zoom_fit_mode {
                        this.zoom_to_actual(cx);
                    } else {
                        this.zoom_to_fit(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                    this.context_menu_pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.open_menu(ActiveMenu::ContextMenu, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                let x = f32::from(ev.position.x);
                let y = f32::from(ev.position.y);
                this.pointer_pos = (x, y);

                // Edge hover arrows smoothly animate in/out based on pointer proximity
                let cw = this.canvas_size.0.max(200.0);
                let show_left = !this.state.entries.is_empty() && x < cw * 0.14;
                let show_right = !this.state.entries.is_empty() && x > cw * 0.86;
                if show_left != this.left_arrow_hover.is_open() {
                    if show_left {
                        this.left_arrow_hover.open();
                    } else {
                        this.left_arrow_hover.close();
                    }
                    cx.notify();
                }
                if show_right != this.right_arrow_hover.is_open() {
                    if show_right {
                        this.right_arrow_hover.open();
                    } else {
                        this.right_arrow_hover.close();
                    }
                    cx.notify();
                }

                if this.canvas_dragging
                    && let Some((ox, oy)) = this.drag_origin
                {
                    let dx = x - ox;
                    let dy = y - oy;
                    let force_drag_out = ev.modifiers.alt;

                    // Unzoomed canvas OR Alt+Drag triggers native Windows OLE Copy Drag-Out (>=8px)
                    if (this.is_unzoomed() || force_drag_out)
                        && !this.drag_out_dispatched
                        && exceeds_drag_threshold((ox, oy), (x, y))
                    {
                        this.drag_out_dispatched = true;
                        this.canvas_dragging = false;
                        if let Some(entry) = this.active_entry().cloned() {
                            this.trigger_drag_out_for_entry(&entry, cx);
                        }
                        return;
                    }

                    // Zoomed canvas -> smooth 1:1 pan with time-normalized inertial velocity & bounds clamping
                    if !this.is_unzoomed() {
                        let new_x = this.drag_pan_start.0 + dx;
                        let new_y = this.drag_pan_start.1 + dy;
                        let now = std::time::Instant::now();
                        let move_dt = now
                            .saturating_duration_since(this.last_pan_move_at)
                            .as_secs_f32()
                            .clamp(0.004, 0.1);
                        this.last_pan_move_at = now;
                        let vx = ((new_x - this.pan_x.value()) / move_dt).clamp(-2400.0, 2400.0);
                        let vy = ((new_y - this.pan_y.value()) / move_dt).clamp(-2400.0, 2400.0);
                        this.pan_velocity = (vx * 0.35, vy * 0.35);
                        this.pan_x.snap_to(new_x);
                        this.pan_y.snap_to(new_y);
                        this.clamp_current_pan();
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, _cx| {
                    this.canvas_dragging = false;
                    this.drag_origin = None;
                    this.pending_drag_out = None;
                    this.slider_dragging = false;
                }),
            );

        // Main content: Empty welcome, Error banner, 2-Up Compare, or Single Hero Photo
        if self.state.entries.is_empty() {
            root = root.child(self.render_empty_state(palette, cx));
        } else if let Some((err, missing_hevc)) = &self.last_decode_error {
            let err_msg = err.clone();
            let hevc_flag = *missing_hevc;
            root = root.child(
                div()
                    .p(px(24.0))
                    .rounded(px(12.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(palette.text_primary)
                            .child(err_msg),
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
            );
        } else if let Some(cmp) = self.state.compare {
            root = root.child(self.render_compare_2up(cmp.focused, palette, cx));
        } else if let Some(photo) = &self.current_photo {
            root = root.child(self.render_single_photo(photo, palette));
        } else if self
            .pending_nav_since
            .is_some_and(|t| t.elapsed() > Duration::from_millis(35))
        {
            // Only show a clean subtle loading pill after the 35ms anti-mosaic grace window!
            root = root.child(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(px(12.5))
                    .text_color(palette.text_secondary)
                    .child("正在极速解码高清图像..."),
            );
        }

        // Floating edge Prev/Next animated pills
        if !self.state.entries.is_empty() && self.left_arrow_hover.should_render() {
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
                    .bg(with_alpha(palette.surface_elevated, 0.84 * p))
                    .border_1()
                    .border_color(with_alpha(palette.border, 0.8 * p))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let h = palette.pill_hover;
                        move |s| s.bg(h)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.step_image(-1, cx)))
                    .child(svg_icon(icons::ICON_CHEVRON_LEFT, 20.0, palette.text_primary)),
            );
        }

        if !self.state.entries.is_empty() && self.right_arrow_hover.should_render() {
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
                    .bg(with_alpha(palette.surface_elevated, 0.84 * p))
                    .border_1()
                    .border_color(with_alpha(palette.border, 0.8 * p))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let h = palette.pill_hover;
                        move |s| s.bg(h)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.step_image(1, cx)))
                    .child(svg_icon(icons::ICON_CHEVRON_RIGHT, 20.0, palette.text_primary)),
            );
        }

        root
    }

    fn render_single_photo(
        &self,
        photo: &RenderedPhoto,
        palette: &ThemePalette,
    ) -> impl IntoElement {
        let zoom = self.effective_zoom();
        let pulse = self.rotate_pulse.value().clamp(0.85, 1.05);
        let flip_sx = self.flip_h_anim.value().clamp(0.05, 1.05);
        let flip_sy = self.flip_v_anim.value().clamp(0.05, 1.05);
        let disp_w = (photo.display_frame.width as f32 * zoom * pulse * flip_sx).max(8.0);
        let disp_h = (photo.display_frame.height as f32 * zoom * pulse * flip_sy).max(8.0);
        let slide_x = self.page_slide_spring.value();
        let ox = self.pan_x.value() + slide_x;
        let oy = self.pan_y.value();

        let source_tag = decode_source_badge(photo.display_frame.source);

        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            // Previous frame smooth crossfade underneath during single-press flips
            .when_some(self.prev_photo_fade.clone(), |el, (prev_img, alpha)| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(alpha)
                        .child(
                            img(prev_img)
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
            })
            // Active crisp GPU photo frame + optional Focus Peaking / Clipping overlay
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .ml(px(ox * 2.0))
                    .mt(px(oy * 2.0))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .opacity(self.page_fade)
                    .child(
                        img(Arc::clone(&photo.render_image))
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .object_fit(ObjectFit::Fill),
                    )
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
            // Subtle floating decode-mode badge (RAW / 内嵌预览 / 仅预览) in top-left corner of canvas
            .when(!source_tag.is_empty(), |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(10.0))
                        .left(px(14.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(palette.badge_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(source_tag),
                )
            })
    }

    fn render_compare_2up(
        &self,
        focused: ComparePane,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pane_w = ((self.canvas_size.0 - 16.0) * 0.5).max(120.0);
        let pane_h = (self.canvas_size.1 - 12.0).max(120.0);
        let shared_zoom_fit = self.zoom_fit_mode;
        let shared_zoom = self.effective_zoom();
        let shared_ox = self.pan_x.value();
        let shared_oy = self.pan_y.value();

        let render_pane = |id: &'static str,
                           label: String,
                           photo: Option<&RenderedPhoto>,
                           is_focused: bool,
                           sharpness: Option<f32>| {
            div()
                .id(id)
                .flex_1()
                .h_full()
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
                .when_some(photo, |el, p| {
                    let iw = p.display_frame.width.max(1) as f32;
                    let ih = p.display_frame.height.max(1) as f32;
                    let pane_fit = (pane_w / iw).min(pane_h / ih).min(1.0);
                    let z = if shared_zoom_fit {
                        pane_fit
                    } else {
                        shared_zoom
                    };
                    let dw = (iw * z).max(8.0);
                    let dh = (ih * z).max(8.0);
                    el.child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .ml(px(shared_ox * 2.0))
                            .mt(px(shared_oy * 2.0))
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
                        .top(px(10.0))
                        .left(px(10.0))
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
                        .text_color(palette.text_primary)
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
                    self.compare_left_metadata.as_ref().map(|m| m.2),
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
                    self.current_metadata.as_ref().map(|m| m.2),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(c) = &mut this.state.compare {
                        c.focused = ComparePane::Right;
                        cx.notify();
                    }
                })),
            )
            // Floating 2-Up action bar at top-center
            .child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(8.0))
                            .bg(palette.surface_elevated)
                            .border_1()
                            .border_color(palette.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                pill_button("btn-2up-swap", "交换左右", None, None, false, palette)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.swap_compare_panes(cx);
                                    })),
                            )
                            .child(
                                pill_button("btn-2up-exit", "退出对比", None, None, false, palette)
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
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .p(px(36.0))
            .rounded(px(14.0))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(svg_icon(icons::ICON_IMAGE_DIM, 44.0, palette.accent))
            .child(
                div()
                    .text_size(px(18.0))
                    .text_color(palette.text_primary)
                    .child("LumaView 极速相机 RAW 查看器"),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(palette.text_secondary)
                    .child("支持尼康 NEF · 索尼 ARW · 佳能 CR3/CR2 · 富士 RAF · DNG · JPG 等 39 种格式"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .mt(px(6.0))
                    .child(
                        pill_button(
                            "empty-open-file",
                            "打开图片 / RAW 文件 (Ctrl+O)",
                            Some(icons::ICON_FOLDER),
                            None,
                            true,
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_file_picker(cx))),
                    )
                    .child(
                        pill_button(
                            "empty-settings",
                            "偏好设置 & 默认打开方式",
                            Some(icons::ICON_SETTINGS),
                            None,
                            false,
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_settings_modal(cx))),
                    ),
            )
    }
}
