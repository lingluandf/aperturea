//! 42px bottom status & zoom control bar:
//! - Genuine disabled states when empty or on video (zero ghost interactions on empty canvas)
//! - Overflow-safe truncated EXIF telemetry (never collides with center icons on narrow windows)
//! - Hover Tooltips on every icon button + cursor-locked logarithmic 5%..1600% zoom slider
//! - Automatically hides redundant image zoom slider on video so two sliders never stack.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, canvas, div, px};

use crate::app::{ActiveMenu, LumaViewApp, format_file_size};
use crate::components::button::{
    icon_button, icon_button_disabled, pill_button_disabled, svg_icon,
};
use crate::icons;
use crate::interaction::{slider_x_to_zoom, zoom_to_slider_t};
use crate::theme::ThemePalette;

impl LumaViewApp {
    pub(crate) fn render_statusbar(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_photo = self.active_entry().is_some();
        let has_multi = self.state.entries.len() > 1;
        let is_video = self.current_video_path().is_some();
        let layer_info = self.active_layer_display_info();
        let format_label = layer_info
            .as_ref()
            .map(|(_, ext, _)| ext.clone())
            .unwrap_or_else(|| "—".into());
        let dims_label = self
            .current_photo
            .as_ref()
            .map(|p| format!("{} × {}", p.display_frame.orig_width, p.display_frame.orig_height))
            .unwrap_or_else(|| "—".into());
        let size_label = layer_info
            .as_ref()
            .map(|(_, _, sz)| format_file_size(*sz))
            .unwrap_or_else(|| "—".into());
        let exif_compact = self
            .current_metadata
            .as_ref()
            .map(|a| a.metadata.compact_telemetry())
            .unwrap_or_default();

        // Match Windows 11 Photos: show the target zoom % and slider position immediately
        // on click/double-click/wheel so the numeric readout stays steady while the canvas glides.
        let display_zoom = self.target_zoom();
        let zoom_pct = (display_zoom * 100.0).round() as u32;
        let slider_t = zoom_to_slider_t(display_zoom);
        let track_w = 112.0f32;
        let thumb_x = slider_t * (track_w - 14.0);
        let bounds_sink = Arc::clone(&self.slider_track_bounds);

        let left_group = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_start()
            .gap(px(6.0))
            .pl(px(10.0))
            .pr(px(8.0))
            .child(
                icon_button_disabled(
                    "btn-toggle-filmstrip",
                    icons::ICON_FILMSTRIP,
                    self.filmstrip_presence.is_open(),
                    !has_photo,
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "显示 / 隐藏底部缩略图条", Some("G"), cx);
                }))
                .when(has_photo, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.video_auto_hid_filmstrip = false;
                        this.adjust_auto_hid_filmstrip = false;
                        this.filmstrip_presence.toggle();
                        this.config.show_filmstrip = this.filmstrip_presence.is_open();
                        this.persist_config();
                        if this.filmstrip_presence.is_open() {
                            this.center_filmstrip_on_active(false);
                        }
                        cx.notify();
                    }))
                }),
            )
            .child(
                icon_button_disabled(
                    "btn-toggle-slideshow",
                    icons::ICON_SLIDESHOW,
                    self.slideshow_running,
                    !has_multi,
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "自动幻灯片播放", Some("F5"), cx);
                }))
                .when(has_multi, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.slideshow_running = !this.slideshow_running;
                        this.last_slideshow_tick = std::time::Instant::now();
                        this.show_toast(
                            if this.slideshow_running {
                                "幻灯片播放：已开始"
                            } else {
                                "幻灯片播放：已暂停"
                            },
                            None,
                            cx,
                        );
                    }))
                }),
            )
            .when(has_photo, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .ml(px(4.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(format_label),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .ml(px(6.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(svg_icon(icons::ICON_IMAGE_DIM, 13.0, palette.text_muted))
                        .child(dims_label),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .ml(px(6.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(svg_icon(icons::ICON_DISK, 13.0, palette.text_muted))
                        .child(size_label),
                )
                .when(!exif_compact.is_empty(), |row| {
                    row.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .ml(px(8.0))
                            .text_size(px(11.5))
                            .text_color(palette.text_muted)
                            .child(exif_compact),
                    )
                })
            });

        // Center Info (ⓘ) & Smart Inspection Tools (disabled cleanly when empty / on video)
        let center_group = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .child(
                icon_button_disabled(
                    "btn-info-drawer",
                    icons::ICON_INFO,
                    self.inspector_presence.is_open(),
                    !has_photo,
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "照片 / 视频详情与直方图", Some("I"), cx);
                }))
                .when(has_photo, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        if !this.inspector_presence.is_open() {
                            this.close_adjust_drawer(cx);
                        }
                        this.inspector_presence.toggle();
                        cx.notify();
                    }))
                }),
            )
            .child(
                icon_button_disabled(
                    "btn-smart-tools",
                    icons::ICON_SMART_FOCUS,
                    self.focus_peaking
                        || self.clipping_warning
                        || self.state.compare.is_some()
                        || (self.active_menu == ActiveMenu::SmartToolsPopover
                            && self.menu_presence.is_open()),
                    !has_photo || is_video,
                    palette,
                )
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.set_hover_tooltip(
                        *hovered,
                        if is_video {
                            "专业看图工具（仅图片可用）"
                        } else {
                            "RAW 切换 / 峰值对焦 / 过曝 / 双图对比"
                        },
                        (!is_video).then_some("Space / P / E / C"),
                        cx,
                    );
                }))
                .when(has_photo && !is_video, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.open_menu(ActiveMenu::SmartToolsPopover, cx);
                    }))
                }),
            );

        // Right Zoom & Fullscreen group (hides redundant image zoom slider while playing video!)
        let right_group = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(5.0))
            .pr(px(10.0))
            .when(!is_video, |el| {
                let fit_icon = if self.zoom_fit_mode {
                    icons::ICON_ACTUAL_SIZE
                } else {
                    icons::ICON_FIT
                };
                let fit_tip = if self.zoom_fit_mode {
                    "切换到 100% 原始像素"
                } else {
                    "适应窗口大小"
                };
                let fit_key = if self.zoom_fit_mode { "1" } else { "0" };

                el.child(
                    icon_button_disabled(
                        "btn-fit-actual",
                        fit_icon,
                        !self.zoom_fit_mode,
                        !has_photo,
                        palette,
                    )
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        this.set_hover_tooltip_id("btn-fit-actual", *hovered, fit_tip, Some(fit_key), cx);
                    }))
                    .when(has_photo, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            if this.zoom_fit_mode {
                                this.zoom_to_actual(cx);
                                this.set_hover_tooltip_id(
                                    "btn-fit-actual",
                                    true,
                                    "适应窗口大小",
                                    Some("0"),
                                    cx,
                                );
                            } else {
                                this.zoom_to_fit(cx);
                                this.set_hover_tooltip_id(
                                    "btn-fit-actual",
                                    true,
                                    "切换到 100% 原始像素",
                                    Some("1"),
                                    cx,
                                );
                            }
                        }))
                    }),
                )
                .child(
                    pill_button_disabled(
                        "btn-zoom-dropdown",
                        if has_photo {
                            format!("{zoom_pct}%")
                        } else {
                            "—".into()
                        },
                        None,
                        Some(icons::ICON_CHEVRON_DOWN),
                        self.active_menu == ActiveMenu::ZoomMenu && self.menu_presence.is_open(),
                        !has_photo,
                        palette,
                    )
                    .w(px(74.0))
                    .justify_between()
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "选择缩放比例预设", None, cx);
                    }))
                    .when(has_photo, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.open_menu(ActiveMenu::ZoomMenu, cx);
                        }))
                    }),
                )
                .child(
                    icon_button_disabled("btn-zoom-out", icons::ICON_ZOOM_OUT, false, !has_photo, palette)
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "缩小", Some("-"), cx);
                        }))
                        .when(has_photo, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.step_zoom_button(false, cx);
                            }))
                        }),
                )
                .child(
                    div()
                        .id("zoom-slider-track")
                        .w(px(track_w))
                        .h(px(24.0))
                        .relative()
                        .flex()
                        .items_center()
                        .when(has_photo, |s| {
                            s.cursor_pointer().on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                                    let click_x = f32::from(ev.position.x);
                                    this.slider_dragging = true;
                                    this.slider_drag_origin_x = click_x;
                                    this.slider_drag_engaged = false;
                                    let (left, width) = *this.slider_track_bounds.lock();
                                    let target = slider_x_to_zoom(click_x, left, width);
                                    this.set_zoom_target_from_slider(target, cx);
                                }),
                            )
                        })
                        .when(!has_photo, |s| s.opacity(0.35))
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
                        .child(
                            div()
                                .w_full()
                                .h(px(4.0))
                                .rounded_full()
                                .bg(palette.slider_track),
                        )
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .w(px(thumb_x + 7.0))
                                .h(px(4.0))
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
                    icon_button_disabled("btn-zoom-in", icons::ICON_ZOOM_IN, false, !has_photo, palette)
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "放大", Some("+"), cx);
                        }))
                        .when(has_photo, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.step_zoom_button(true, cx);
                            }))
                        }),
                )
            })
            .child(
                icon_button(
                    "btn-fullscreen",
                    icons::ICON_FULLSCREEN,
                    self.is_fullscreen,
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip_id(
                        "btn-fullscreen",
                        *hovered,
                        if this.is_fullscreen {
                            "退出全屏"
                        } else {
                            "沉浸全屏查看"
                        },
                        Some("F11"),
                        cx,
                    );
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    window.toggle_fullscreen();
                    this.is_fullscreen = !this.is_fullscreen;
                    cx.notify();
                })),
            );

        div()
            .id("statusbar")
            .h(px(42.0))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(palette.chrome_bg)
            .border_t_1()
            .border_color(palette.border_subtle)
            .child(left_group)
            .child(center_group)
            .child(right_group)
    }
}
