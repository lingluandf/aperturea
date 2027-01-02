//! Unified 48px Aperturea frameless titlebar shared seamlessly by Gallery and Viewer modes:
//! - Left (pixel-locked across both modes): Brand logo | Sidebar toggle | Prominent `[▦ 图库 | ▢ 查看]` switcher
//! - Center (native Windows drag area): Breadcrumbs + folder history (Gallery) OR Filename + badge + counter (Viewer)
//! - Right: Focused contextual tools (Filter/Sort/Layout in Gallery; Adjust/Rotate/Save/Trash/OpenWith in Viewer)
//!   + unified More menu + identical Windows Min/Max/Close controls.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, WindowControlArea, canvas, div, px, rgba};
use lumaview_core::config::GalleryLayoutMode;
use lumaview_core::gallery_layout::GalleryFilter;
use lumaview_core::scanner::SortOrder;

use crate::app::{ActiveMenu, LumaViewApp};
use crate::components::button::{
    danger_icon_button, icon_button, icon_button_disabled, pill_button, pill_button_disabled,
    svg_icon, svg_icon_group_hover, toolbar_divider,
};
use crate::icons;
use crate::theme::{ThemePalette, with_alpha};
use crate::views::gallery::{breadcrumb_segments, sort_key_label_zh};

impl LumaViewApp {
    pub(crate) fn render_titlebar(
        &self,
        palette: &ThemePalette,
        is_maximized: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let in_gallery = self.is_gallery_mode();
        let total = self.state.entries.len();
        let has_photo = self.active_entry().is_some();
        let is_video = self.current_video_path().is_some();
        let can_transform = has_photo && !is_video;
        let can_enter_viewer = total > 0;
        let can_enter_gallery = self.current_dir.is_some() || total > 0;
        let sidebar_open = self.gallery.sidebar_presence.is_open();

        // 1. LEFT CLUSTER (exact same X/Y coordinates in Gallery & Viewer — zero shell jump!)
        let mode_switcher = div()
            .id("unified-mode-switcher")
            .h(px(30.0))
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(palette.pill_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .gap(px(2.0))
            // [▦ 图库] tab
            .child({
                let active = in_gallery;
                let enabled = active || can_enter_gallery;
                let hover_bg = palette.pill_hover;
                let active_bg = with_alpha(palette.accent, if palette.is_dark { 0.30 } else { 0.16 });
                let active_border = with_alpha(palette.accent, 0.55);
                div()
                    .id("mode-tab-gallery")
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .bg(if active { active_bg } else { rgba(0x00000000).into() })
                    .border_1()
                    .border_color(if active {
                        active_border
                    } else {
                        rgba(0x00000000).into()
                    })
                    .text_size(px(12.0))
                    .font_weight(if active {
                        gpui::FontWeight::MEDIUM
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.text_primary
                    } else if enabled {
                        palette.text_secondary
                    } else {
                        palette.text_muted
                    })
                    .when(enabled && !active, |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                    })
                    .when(!enabled, |el| el.opacity(0.4))
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "切换到图库视图浏览整个文件夹", Some("G"), cx);
                    }))
                    .when(enabled && !active, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.return_to_gallery(cx);
                        }))
                    })
                    .child(svg_icon(
                        icons::ICON_GRID,
                        13.0,
                        if active {
                            palette.accent
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .child("图库")
            })
            // [▢ 查看] tab
            .child({
                let active = !in_gallery;
                let enabled = active || can_enter_viewer;
                let hover_bg = palette.pill_hover;
                let active_bg = with_alpha(palette.accent, if palette.is_dark { 0.30 } else { 0.16 });
                let active_border = with_alpha(palette.accent, 0.55);
                div()
                    .id("mode-tab-viewer")
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .bg(if active { active_bg } else { rgba(0x00000000).into() })
                    .border_1()
                    .border_color(if active {
                        active_border
                    } else {
                        rgba(0x00000000).into()
                    })
                    .text_size(px(12.0))
                    .font_weight(if active {
                        gpui::FontWeight::MEDIUM
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.text_primary
                    } else if enabled {
                        palette.text_secondary
                    } else {
                        palette.text_muted
                    })
                    .when(enabled && !active, |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                    })
                    .when(!enabled, |el| el.opacity(0.4))
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "切换到单图查看器", Some("Enter"), cx);
                    }))
                    .when(enabled && !active, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.open_focused_gallery_item(cx);
                        }))
                    })
                    .child(svg_icon(
                        icons::ICON_IMAGE_DIM,
                        13.0,
                        if active {
                            palette.accent
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .child("查看")
            });

        let left_cluster = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .pl(px(12.0))
            // Aperturea brand mark (window drag area)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .size(px(26.0))
                            .rounded(px(7.0))
                            .bg(with_alpha(palette.accent, 0.18))
                            .border_1()
                            .border_color(with_alpha(palette.accent, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(svg_icon(icons::ICON_APERTUREA_LOGO, 14.5, palette.accent)),
                    )
                    .when(self.viewport_size.0 >= 1040.0, |el| {
                        el.child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child("Aperturea"),
                        )
                    }),
            )
            .child(
                icon_button("btn-toggle-sidebar", icons::ICON_SIDEBAR, sidebar_open, palette)
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "展开 / 收起左侧文件夹栏", None, cx);
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_sidebar(cx);
                    })),
            )
            .child(mode_switcher);

        // 2. CENTER CLUSTER (true Windows drag surface + contextual Breadcrumbs OR Filename)
        let center_cluster = if in_gallery {
            let can_back = !self.gallery.folder_back_stack.is_empty();
            let can_fwd = !self.gallery.folder_forward_stack.is_empty();

            let mut bc = div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(4.0));

            if let Some(dir) = self.current_dir.as_deref() {
                let segs = breadcrumb_segments(dir);
                let total_segs = segs.len();
                let start_idx = total_segs.saturating_sub(3);
                bc = bc.child(
                    div()
                        .flex_shrink_0()
                        .mr(px(2.0))
                        .child(svg_icon(icons::ICON_FOLDER, 14.0, palette.text_muted)),
                );
                if start_idx > 0 {
                    let parent_ellipsis = segs[start_idx - 1].1.clone();
                    let hover_bg = palette.pill_hover;
                    bc = bc
                        .child(
                            div()
                                .id("tb-bc-ellipsis")
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    this.set_hover_tooltip(*hovered, "返回上级目录", None, cx);
                                }))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(palette.text_muted)
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.navigate_folder_with_history(parent_ellipsis.clone(), cx);
                                }))
                                .child("…"),
                        )
                        .child(div().text_size(px(11.5)).text_color(palette.text_muted).child("›"));
                }
                for (offset, (label, full_path)) in segs[start_idx..].iter().enumerate() {
                    let is_last = start_idx + offset + 1 == total_segs;
                    if offset > 0 {
                        bc = bc.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(palette.text_muted)
                                .child("›"),
                        );
                    }
                    let path_clone = full_path.clone();
                    let hover_bg = palette.pill_hover;
                    let mut seg = div()
                        .id(("tb-bc", start_idx + offset))
                        .min_w_0()
                        .px(px(5.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .truncate()
                        .text_size(px(if is_last { 13.0 } else { 12.0 }))
                        .text_color(if is_last {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        });
                    if is_last {
                        seg = seg.font_weight(gpui::FontWeight::MEDIUM);
                    } else {
                        seg = seg
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate_folder_with_history(path_clone.clone(), cx);
                            }));
                    }
                    bc = bc.child(seg.child(label.clone()));
                }
            } else {
                bc = bc.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(palette.text_muted)
                        .child("未选择文件夹 — 拖入文件夹或点击左侧打开"),
                );
            }

            // Keep WindowControlArea::Drag strictly on the empty trailing spacer so OS WM_NCHITTEST
            // never swallows clicks on Back/Forward/Breadcrumb buttons or triggers unintended maximize!
            div()
                .flex_1()
                .min_w(px(60.0))
                .h_full()
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .overflow_hidden()
                .child(
                    icon_button_disabled("tb-gal-back", icons::ICON_ARROW_LEFT, false, !can_back, palette)
                        .w(px(26.0))
                        .h(px(26.0))
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "返回上一个文件夹", Some("Alt+←"), cx);
                        }))
                        .when(can_back, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| this.gallery_go_back(cx)))
                        }),
                )
                .child(
                    icon_button_disabled("tb-gal-fwd", icons::ICON_ARROW_RIGHT, false, !can_fwd, palette)
                        .w(px(26.0))
                        .h(px(26.0))
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "前进到下一个文件夹", Some("Alt+→"), cx);
                        }))
                        .when(can_fwd, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| this.gallery_go_forward(cx)))
                        }),
                )
                .child(bc)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(24.0))
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                )
        } else {
            let entry = self.active_entry().cloned();
            let title_text = self
                .active_layer_display_info()
                .map(|(name, _, _)| name)
                .unwrap_or_else(|| "Aperturea — 拖入图片或文件夹开始浏览".to_owned());
            let badge_text = entry.as_ref().map(|e| e.badge_label());
            let brand_dot = self.active_brand_dot();
            let index_badge =
                (total > 0).then(|| format!("{} / {}", self.state.current_index + 1, total));

            let mut strip = div()
                .id("title-filename-strip")
                .min_w_0()
                .max_w(px(460.0))
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.0))
                .overflow_hidden()
                .window_control_area(WindowControlArea::Drag);

            if let Some(dot) = brand_dot {
                strip = strip.child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(dot));
            }
            strip = strip.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(title_text),
            );
            if let Some(b) = badge_text {
                strip = strip.child(
                    div()
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(palette.pill_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(10.0))
                        .text_color(palette.text_secondary)
                        .child(b),
                );
            }
            if let Some(idx_text) = index_badge {
                strip = strip.child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(palette.accent_soft)
                        .text_size(px(10.5))
                        .text_color(palette.accent)
                        .child(idx_text),
                );
            }

            div()
                .flex_1()
                .min_w(px(60.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .window_control_area(WindowControlArea::Drag)
                .child(strip)
        };

        // 3. RIGHT CLUSTER (clean mode-specific high-frequency tools + shared More + Win caption controls)
        let mode_actions = if in_gallery {
            let mut filter_pills = div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .p(px(2.0))
                .rounded(px(8.0))
                .bg(palette.pill_bg)
                .border_1()
                .border_color(palette.border_subtle);
            for (i, &flt) in GalleryFilter::ALL_VARIANTS.iter().enumerate() {
                let active = self.gallery.filter == flt;
                let hover_bg = palette.pill_hover;
                filter_pills = filter_pills.child(
                    div()
                        .id(("tb-gal-flt", i))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .bg(if active {
                            palette.surface_elevated
                        } else {
                            rgba(0x00000000)
                        })
                        .text_size(px(11.5))
                        .text_color(if active {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .hover(move |s| if active { s } else { s.bg(hover_bg) })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_gallery_filter(flt, cx);
                        }))
                        .child(flt.label_zh()),
                );
            }

            let sort_bounds_sink = Arc::clone(&self.gallery.sort_btn_bounds);
            let sort_arrow = match self.config.sort_order {
                SortOrder::Asc => "↑",
                SortOrder::Desc => "↓",
            };
            let sort_label = format!("{} {}", sort_key_label_zh(self.config.sort_key), sort_arrow);

            let cur_layout = self.config.gallery_layout;
            let layout_switch = div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .p(px(2.0))
                .rounded(px(8.0))
                .bg(palette.pill_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .id("tb-layout-masonry")
                        .w(px(28.0))
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if cur_layout == GalleryLayoutMode::Masonry {
                            with_alpha(palette.accent, 0.28)
                        } else {
                            rgba(0x00000000).into()
                        })
                        .when(cur_layout != GalleryLayoutMode::Masonry, |el| {
                            let h = palette.pill_hover;
                            el.hover(move |s| s.bg(h))
                        })
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "原画幅瀑布流错峰排列（推荐）", None, cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_gallery_layout_mode(GalleryLayoutMode::Masonry, cx);
                        }))
                        .child(svg_icon(
                            icons::ICON_MASONRY,
                            14.0,
                            if cur_layout == GalleryLayoutMode::Masonry {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            },
                        )),
                )
                .child(
                    div()
                        .id("tb-layout-justified")
                        .w(px(28.0))
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if cur_layout == GalleryLayoutMode::Justified {
                            with_alpha(palette.accent, 0.28)
                        } else {
                            rgba(0x00000000).into()
                        })
                        .when(cur_layout != GalleryLayoutMode::Justified, |el| {
                            let h = palette.pill_hover;
                            el.hover(move |s| s.bg(h))
                        })
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "原画幅等高满行排列", None, cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_gallery_layout_mode(GalleryLayoutMode::Justified, cx);
                        }))
                        .child(svg_icon(
                            icons::ICON_JUSTIFIED,
                            14.0,
                            if cur_layout == GalleryLayoutMode::Justified {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            },
                        )),
                )
                .child(
                    div()
                        .id("tb-layout-square")
                        .w(px(28.0))
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if cur_layout == GalleryLayoutMode::SquareGrid {
                            with_alpha(palette.accent, 0.28)
                        } else {
                            rgba(0x00000000).into()
                        })
                        .when(cur_layout != GalleryLayoutMode::SquareGrid, |el| {
                            let h = palette.pill_hover;
                            el.hover(move |s| s.bg(h))
                        })
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "1:1 正方形网格", None, cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_gallery_layout_mode(GalleryLayoutMode::SquareGrid, cx);
                        }))
                        .child(svg_icon(
                            icons::ICON_GRID,
                            14.0,
                            if cur_layout == GalleryLayoutMode::SquareGrid {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            },
                        )),
                );

            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(
                    self.viewport_size.0 >= 920.0 || self.gallery.filter != GalleryFilter::All,
                    |row| row.child(filter_pills),
                )
                .child(
                    div()
                        .relative()
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    *sort_bounds_sink.lock() = (
                                        f32::from(bounds.origin.x),
                                        f32::from(bounds.origin.y),
                                        f32::from(bounds.size.width).max(40.0),
                                        f32::from(bounds.size.height).max(24.0),
                                    );
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            pill_button(
                                "tb-gal-sort",
                                sort_label,
                                Some(icons::ICON_SORT),
                                Some(icons::ICON_CHEVRON_DOWN),
                                self.active_menu == ActiveMenu::GallerySortMenu
                                    && self.menu_presence.is_open(),
                                palette,
                            )
                            .h(px(28.0))
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "排序方式与升降序", None, cx);
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_menu(ActiveMenu::GallerySortMenu, cx);
                            })),
                        ),
                )
                .child(layout_switch)
        } else {
            let has_edits = can_transform && !self.adjustment.params().is_identity();
            let drawer_open = self.adjust_presence.is_open();

            div()
                .flex()
                .items_center()
                .gap(px(3.0))
                // 1. Adjust Studio
                .child(
                    icon_button_disabled(
                        "btn-adjustments",
                        icons::ICON_ADJUST,
                        drawer_open,
                        !can_transform,
                        palette,
                    )
                    .relative()
                    .when(has_edits && !drawer_open, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(4.0))
                                .right(px(4.0))
                                .size(px(4.5))
                                .rounded_full()
                                .bg(palette.accent),
                        )
                    })
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        this.set_hover_tooltip(
                            *hovered,
                            if is_video {
                                "视频暂不支持图片调色"
                            } else {
                                "专业调色与智能 AI 优化"
                            },
                            (!is_video).then_some("A"),
                            cx,
                        );
                    }))
                    .when(can_transform, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_adjust_drawer(cx);
                        }))
                    }),
                )
                // 2. Rotate CW (CCW / Flip / Reset live cleanly in ••• & shortcuts R/Shift+R/H/V/Ctrl+0)
                .child(
                    icon_button_disabled(
                        "btn-rotate-cw",
                        icons::ICON_ROTATE_CW,
                        false,
                        !can_transform,
                        palette,
                    )
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        this.set_hover_tooltip(
                            *hovered,
                            if is_video { "视频暂不支持旋转" } else { "顺时针旋转 90°（Shift+R 逆时针）" },
                            (!is_video).then_some("R"),
                            cx,
                        );
                    }))
                    .when(can_transform, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                        }))
                    }),
                )
                // 3. Save Visible (shows active accent state while background export is running)
                .child(
                    icon_button_disabled(
                        "btn-save-visible",
                        icons::ICON_SAVE,
                        self.export_limiter.is_busy(),
                        !can_transform,
                        palette,
                    )
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        this.set_hover_tooltip(
                            *hovered,
                            if is_video {
                                "视频暂不支持另存为图片"
                            } else if this.export_limiter.is_busy() {
                                "正在导出全分辨率副本…"
                            } else {
                                "另存当前视图为全分辨率副本"
                            },
                            (!is_video).then_some("Ctrl+S"),
                            cx,
                        );
                    }))
                    .when(can_transform, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.save_visible_dialog(cx);
                        }))
                    }),
                )
                // 4. Delete to Recycle Bin
                .child(
                    danger_icon_button("btn-trash", icons::ICON_TRASH, !has_photo, palette)
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "移入回收站", Some("Del"), cx);
                        }))
                        .when(has_photo, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.request_delete_current(cx);
                            }))
                        }),
                )
                .child(toolbar_divider(palette))
                // 5. Open With external app
                .child(
                    pill_button_disabled(
                        "btn-open-with",
                        "打开方式",
                        None,
                        Some(icons::ICON_CHEVRON_DOWN),
                        self.active_menu == ActiveMenu::OpenWithMenu && self.menu_presence.is_open(),
                        !has_photo,
                        palette,
                    )
                    .h(px(28.0))
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "使用外部修图软件 / 播放器打开", None, cx);
                    }))
                    .when(has_photo, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.open_menu(ActiveMenu::OpenWithMenu, cx);
                        }))
                    }),
                )
        };

        let right_cluster = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(mode_actions)
            .child(
                icon_button(
                    "btn-more-menu",
                    icons::ICON_MORE,
                    self.active_menu == ActiveMenu::MoreMenu && self.menu_presence.is_open(),
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "更多操作、变换与偏好设置", None, cx);
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_menu(ActiveMenu::MoreMenu, cx);
                })),
            )
            // Identical Windows caption buttons across BOTH modes (with Restore icon when maximized + white X on red hover!)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.0))
                    .ml(px(4.0))
                    .child(
                        div()
                            .id("win-min")
                            .window_control_area(WindowControlArea::Min)
                            .w(px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_primary)
                            .hover({
                                let h = palette.pill_hover;
                                move |s| s.bg(h)
                            })
                            .on_click(|_, window, _| window.minimize_window())
                            .child(svg_icon(icons::ICON_WIN_MIN, 13.0, palette.text_primary)),
                    )
                    .child(
                        div()
                            .id("win-max")
                            .window_control_area(WindowControlArea::Max)
                            .w(px(44.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_primary)
                            .hover({
                                let h = palette.pill_hover;
                                move |s| s.bg(h)
                            })
                            .on_click(|_, window, _| window.zoom_window())
                            .child(svg_icon(
                                if is_maximized {
                                    icons::ICON_WIN_RESTORE
                                } else {
                                    icons::ICON_WIN_MAX
                                },
                                13.0,
                                palette.text_primary,
                            )),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .group("win-close-btn")
                            .window_control_area(WindowControlArea::Close)
                            .w(px(46.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_primary)
                            .hover({
                                let danger = palette.danger_hover;
                                move |s| s.bg(danger).text_color(gpui::rgb(0xFFFFFF))
                            })
                            .on_click(|_, window, _| window.remove_window())
                            .child(svg_icon_group_hover(
                                icons::ICON_WIN_CLOSE,
                                13.0,
                                palette.text_primary,
                                "win-close-btn",
                                gpui::rgb(0xFFFFFF),
                            )),
                    ),
            );

        div()
            .id("titlebar")
            .h(px(48.0))
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .bg(palette.chrome_bg)
            .child(left_cluster)
            .child(center_cluster)
            .child(right_cluster)
    }
}
