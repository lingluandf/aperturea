//! Unified 40px bottom status & scale control bar shared seamlessly by Gallery and Viewer modes:
//! - Left: Gallery counts/total size/progress OR Viewer filmstrip/slideshow/format/dims/EXIF
//! - Center: Gallery layout badge OR Viewer info/smart tools
//! - Right (exact same scale-slider slot in BOTH modes!):
//!   - Gallery: Thumbnail size slider (`72–400 px`, `Ctrl+Wheel`)
//!   - Viewer: Logarithmic zoom slider (`5%–1600%`, `Ctrl+Wheel` / wheel) + Fullscreen toggle.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, canvas, div, px, rgb};
use lumaview_core::config::GalleryLayoutMode;
use lumaview_core::gallery_layout::{GalleryFilter, thumb_size_to_slider_t};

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
        let in_gallery = self.is_gallery_mode();

        let (left_group, center_group, right_group) = if in_gallery {
            let total = self.state.entries.len();
            let shown = self.gallery.filtered_indices.len();
            let sel = self.gallery.selected_entries.len();
            let total_size_str = format_file_size(self.gallery.filtered_total_bytes);

            let summary = if total == 0 {
                "0 项".to_owned()
            } else {
                let mut parts = Vec::new();
                if self.gallery.filter != GalleryFilter::All {
                    parts.push(format!("筛选 {shown} / {total} 项"));
                } else {
                    parts.push(format!("{total} 项"));
                }
                if sel > 0 {
                    parts.push(format!("已选 {sel} 项"));
                }
                parts.push(format!("共 {total_size_str}"));
                parts.join("  ·  ")
            };

            let pending_thumbs = self.cache.gallery_pending_count();
            let is_busy = self.is_scanning() || pending_thumbs > 0;
            let layout_label = match self.config.gallery_layout {
                GalleryLayoutMode::Masonry => "瀑布流 · 原画幅",
                GalleryLayoutMode::Justified => "等高行 · 原画幅",
                GalleryLayoutMode::SquareGrid => "1:1 网格",
            };
            let size_px = self.gallery.thumb_size_live.round() as u32;
            let slider_t = thumb_size_to_slider_t(self.gallery.thumb_size_live);
            let slider_w = 120.0f32;
            let thumb_x = slider_t * (slider_w - 14.0);
            let slider_bounds_sink = Arc::clone(&self.gallery.thumb_slider_bounds);

            let left = div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(10.0))
                .pl(px(14.0))
                .pr(px(8.0))
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(svg_icon(icons::ICON_GRID, 13.5, palette.text_muted))
                .child(div().min_w_0().truncate().child(summary))
                .when(is_busy, |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.0))
                            .text_color(palette.accent)
                            .child(
                                div()
                                    .w(px(36.0))
                                    .h(px(3.0))
                                    .rounded_full()
                                    .bg(palette.accent_soft)
                                    .overflow_hidden()
                                    .child(div().w(px(18.0)).h_full().rounded_full().bg(palette.accent)),
                            )
                            .child(if self.is_scanning() {
                                "正在扫描…"
                            } else {
                                "预热缩略图…"
                            }),
                    )
                });

            let center = div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(total > 0, |c| {
                    let hover_bg = palette.pill_hover;
                    c.child(
                        div()
                            .id("sb-cycle-layout")
                            .h(px(24.0))
                            .px(px(9.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(palette.text_muted)
                            .hover(move |s| s.bg(hover_bg).text_color(palette.text_primary))
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "点击切换排列模式（瀑布流 / 等高行 / 方形）", None, cx);
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = match this.config.gallery_layout {
                                    GalleryLayoutMode::Masonry => GalleryLayoutMode::Justified,
                                    GalleryLayoutMode::Justified => GalleryLayoutMode::SquareGrid,
                                    GalleryLayoutMode::SquareGrid => GalleryLayoutMode::Masonry,
                                };
                                this.set_gallery_layout_mode(next, cx);
                            }))
                            .child(layout_label),
                    )
                });

            let right = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(7.0))
                .pr(px(12.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(format!("{size_px} px")),
                )
                .child(
                    div()
                        .id("sb-gal-size-dec")
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover({
                            let h = palette.pill_hover;
                            move |s| s.bg(h)
                        })
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "缩小缩略图", Some("Ctrl+-"), cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step_gallery_thumb_size(-1, None, cx);
                        }))
                        .child(svg_icon(icons::ICON_IMAGE_SMALL, 14.5, palette.text_secondary)),
                )
                .child(
                    div()
                        .id("gal-size-slider")
                        .w(px(slider_w))
                        .h(px(24.0))
                        .relative()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(
                                *hovered,
                                "拖动或 Ctrl+滚轮 调节缩略图大小 (72–400px)",
                                Some("Ctrl+滚轮"),
                                cx,
                            );
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                let x = f32::from(ev.position.x);
                                this.gallery.thumb_slider_dragging = true;
                                this.apply_gallery_thumb_slider_drag(x, false, cx);
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    *slider_bounds_sink.lock() = (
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
                                .bg(rgb(0xF8FAFC))
                                .border_2()
                                .border_color(palette.accent)
                                .shadow_sm(),
                        ),
                )
                .child(
                    div()
                        .id("sb-gal-size-inc")
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover({
                            let h = palette.pill_hover;
                            move |s| s.bg(h)
                        })
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "放大缩略图", Some("Ctrl++"), cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.step_gallery_thumb_size(1, None, cx);
                        }))
                        .child(svg_icon(icons::ICON_IMAGE_LARGE, 15.5, palette.text_secondary)),
                )
                .child(
                    icon_button("btn-fullscreen", icons::ICON_FULLSCREEN, self.is_fullscreen, palette)
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip_id(
                                "btn-fullscreen",
                                *hovered,
                                if this.is_fullscreen { "退出全屏" } else { "全屏显示" },
                                Some("F11"),
                                cx,
                            );
                        }))
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.toggle_fullscreen();
                            this.is_fullscreen = !this.is_fullscreen;
                            this.set_hover_tooltip_id(
                                "btn-fullscreen",
                                true,
                                if this.is_fullscreen { "退出全屏" } else { "全屏显示" },
                                Some("F11"),
                                cx,
                            );
                            cx.notify();
                        })),
                );

            (left, center, right)
        } else {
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
                .map(|p| {
                    format!(
                        "{} × {}",
                        p.display_frame.orig_width, p.display_frame.orig_height
                    )
                })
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

            let display_zoom = self.target_zoom();
            let zoom_pct = (display_zoom * 100.0).round() as u32;
            let slider_t = zoom_to_slider_t(display_zoom);
            let track_w = 112.0f32;
            let thumb_x = slider_t * (track_w - 14.0);
            let bounds_sink = Arc::clone(&self.slider_track_bounds);

            let left = div()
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
                        this.set_hover_tooltip(*hovered, "显示 / 隐藏底部胶片条", Some("Shift+G"), cx);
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
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        this.set_hover_tooltip_id(
                            "btn-toggle-slideshow",
                            *hovered,
                            if !has_multi {
                                "需要 2 张以上媒体才能播放幻灯片"
                            } else if this.slideshow_running {
                                "暂停幻灯片播放"
                            } else {
                                "自动幻灯片播放"
                            },
                            has_multi.then_some("F5"),
                            cx,
                        );
                    }))
                    .when(has_multi, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.slideshow_running = !this.slideshow_running;
                            this.last_slideshow_tick = std::time::Instant::now();
                            this.set_hover_tooltip_id(
                                "btn-toggle-slideshow",
                                true,
                                if this.slideshow_running {
                                    "暂停幻灯片播放"
                                } else {
                                    "自动幻灯片播放"
                                },
                                Some("F5"),
                                cx,
                            );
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
                            .w(px(1.0))
                            .h(px(16.0))
                            .mx(px(2.0))
                            .bg(palette.border_subtle)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .ml(px(2.0))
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

            let center = div()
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
                            this.toggle_inspector_drawer(cx);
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

            let right = div()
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
                            this.set_hover_tooltip_id(
                                "btn-fit-actual",
                                *hovered,
                                fit_tip,
                                Some(fit_key),
                                cx,
                            );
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
                            self.active_menu == ActiveMenu::ZoomMenu
                                && self.menu_presence.is_open(),
                            !has_photo,
                            palette,
                        )
                        .w(px(80.0))
                        .h(px(26.0))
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
                        icon_button_disabled(
                            "btn-zoom-out",
                            icons::ICON_ZOOM_OUT,
                            false,
                            !has_photo,
                            palette,
                        )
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
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                if has_photo {
                                    this.set_hover_tooltip(
                                        *hovered,
                                        "拖动调节缩放比例（5%–1600%）",
                                        None,
                                        cx,
                                    );
                                }
                            }))
                            .when(has_photo, |s| {
                                s.cursor_pointer().on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                                        cx.stop_propagation();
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
                                    .bg(rgb(0xF8FAFC))
                                    .border_2()
                                    .border_color(palette.accent)
                                    .shadow_sm(),
                            ),
                    )
                    .child(
                        icon_button_disabled(
                            "btn-zoom-in",
                            icons::ICON_ZOOM_IN,
                            false,
                            !has_photo,
                            palette,
                        )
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
                    icon_button("btn-fullscreen", icons::ICON_FULLSCREEN, self.is_fullscreen, palette)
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
                            this.set_hover_tooltip_id(
                                "btn-fullscreen",
                                true,
                                if this.is_fullscreen {
                                    "退出全屏"
                                } else {
                                    "沉浸全屏查看"
                                },
                                Some("F11"),
                                cx,
                            );
                            cx.notify();
                        })),
                );

            (left, center, right)
        };

        div()
            .id("statusbar")
            .h(px(40.0))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(palette.canvas_bg)
            .border_t_1()
            .border_color(palette.border_subtle)
            .child(left_group)
            .child(center_group)
            .child(right_group)
    }
}
