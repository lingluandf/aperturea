//! Animated Fluent dropdown menus, context menu, and secondary submenus
//! — every primary & secondary menu pops in/out smoothly via 120Hz spring presence.

use gpui::prelude::*;
use gpui::{Context, MouseButton, div, px};
use lumaview_core::config::{PairedDragPolicy, StandaloneRawDragPolicy, ThemeMode};
use lumaview_core::scanner::{ActiveLayer, SortKey, SortOrder};
use lumaview_platform_win::display::reveal_in_explorer;

use crate::app::{ActiveMenu, ActiveSubmenu, LumaViewApp};
use crate::components::button::{menu_divider, menu_item_row, menu_item_row_danger, svg_icon};
use crate::icons;
use crate::interaction::compute_submenu_layout;
use crate::theme::{ThemePalette, with_alpha};

/// Computes a viewport-safe top Y coordinate for a floating context menu:
/// opens downward when space permits, flips cleanly upward above the cursor when near the bottom,
/// and clamps inside `[52.0 .. vp_h - est_h - 12.0]` when clicking near the vertical center.
fn clamp_context_menu_top(click_y: f32, est_height: f32, vp_h: f32) -> f32 {
    const MIN_Y: f32 = 52.0;
    const BOTTOM_MARGIN: f32 = 12.0;
    if click_y + est_height <= vp_h - BOTTOM_MARGIN {
        click_y.max(MIN_Y)
    } else {
        let flipped = click_y - est_height;
        if flipped >= MIN_Y {
            flipped
        } else {
            (vp_h - est_height - BOTTOM_MARGIN).max(MIN_Y)
        }
    }
}

impl LumaViewApp {
    pub(crate) fn render_active_menus(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.menu_presence.progress();
        let menu_w: f32 = match self.active_menu {
            ActiveMenu::EditPopover => 252.0,
            ActiveMenu::MoreMenu => 286.0,
            ActiveMenu::OpenWithMenu => 316.0,
            ActiveMenu::SmartToolsPopover => 336.0,
            ActiveMenu::ZoomMenu => 224.0,
            ActiveMenu::ContextMenu => 276.0,
            ActiveMenu::GallerySortMenu => 218.0,
            ActiveMenu::GalleryContextMenu => 248.0,
            ActiveMenu::None => 240.0,
        };
        let submenu_w: f32 = 254.0;
        let is_bottom_anchored = matches!(
            self.active_menu,
            ActiveMenu::SmartToolsPopover | ActiveMenu::ZoomMenu
        );
        let offset_y = if is_bottom_anchored {
            (1.0 - p) * 6.0
        } else {
            (1.0 - p) * -6.0
        };

        let vp_w = self.viewport_size.0;
        let (raw_x, anchor_y) = match self.active_menu {
            ActiveMenu::EditPopover => (10.0, 50.0),
            ActiveMenu::MoreMenu => ((vp_w - 142.0 - menu_w).max(12.0), 50.0),
            // Right-align cleanly underneath [打开方式 ⌄] (left of ••• + window caption controls)
            ActiveMenu::OpenWithMenu => ((vp_w - 178.0 - menu_w).max(12.0), 50.0),
            // Centered directly above bottom-center (i) + [focus] buttons
            ActiveMenu::SmartToolsPopover => (((vp_w - menu_w) * 0.5).max(12.0), 0.0),
            // Aligned directly above bottom-right [xx% ⌄] zoom dropdown pill
            ActiveMenu::ZoomMenu => ((vp_w - 248.0 - menu_w).max(12.0), 0.0),
            ActiveMenu::GallerySortMenu => {
                let (bx, by, bw, bh) = *self.gallery.sort_btn_bounds.lock();
                let x = (bx + bw - menu_w).clamp(12.0, (vp_w - menu_w - 12.0).max(12.0));
                (x, (by + bh + 4.0).max(52.0))
            }
            ActiveMenu::GalleryContextMenu => (
                self.context_menu_pos.0,
                clamp_context_menu_top(self.context_menu_pos.1, 316.0, self.viewport_size.1),
            ),
            ActiveMenu::ContextMenu => {
                let est_h = if self.current_video_path().is_some() {
                    372.0
                } else {
                    496.0
                };
                (
                    self.context_menu_pos.0,
                    clamp_context_menu_top(self.context_menu_pos.1, est_h, self.viewport_size.1),
                )
            }
            ActiveMenu::None => (0.0, 0.0),
        };
        let (anchor_x, flip_left) = compute_submenu_layout(raw_x, menu_w, submenu_w, vp_w);
        let max_panel_h = (self.viewport_size.1 - 64.0).max(160.0);

        let mut primary = div()
            .id("active-menu-panel")
            .w(px(menu_w))
            .max_h(px(max_panel_h))
            .p(px(5.0))
            .rounded(px(10.0))
            .overflow_y_scroll()
            .bg(with_alpha(palette.surface, 0.99 * p))
            .border_1()
            .border_color(with_alpha(palette.border, p))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .opacity(p);

        match self.active_menu {
            ActiveMenu::EditPopover => {
                primary = primary
                    .child(
                        menu_item_row("edit-rot-cw", "顺时针旋转 90°", Some("R"), false, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                            })),
                    )
                    .child(
                        menu_item_row("edit-rot-ccw", "逆时针旋转 90°", Some("Shift+R"), false, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_transform_action(|t| t.rotate_ccw(), "rotate", cx);
                            })),
                    )
                    .child(
                        menu_item_row("edit-flip-h", "水平镜像翻转", Some("H"), self.state.transform.flip_h, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_transform_action(|t| t.toggle_flip_h(), "flip_h", cx);
                            })),
                    )
                    .child(
                        menu_item_row("edit-flip-v", "垂直上下翻转", Some("V"), self.state.transform.flip_v, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_transform_action(|t| t.toggle_flip_v(), "flip_v", cx);
                            })),
                    )
                    .child(
                        menu_item_row("edit-reset", "重置所有预览变换", Some("Ctrl+0"), false, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply_transform_action(|t| t.reset(), "reset", cx);
                                this.close_menus(cx);
                            })),
                    )
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row("edit-save", "另存当前视图...", Some("Ctrl+S"), false, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.save_visible_dialog(cx);
                            })),
                    );
            }
            ActiveMenu::MoreMenu => {
                let in_viewer_image = !self.is_gallery_mode()
                    && self.active_entry().is_some()
                    && self.current_video_path().is_none();
                if !self.is_gallery_mode()
                    && (self.current_dir.is_some() || !self.state.entries.is_empty())
                {
                    primary = primary
                        .child(
                            menu_item_row("more-back-gallery", "返回图库网格", Some("G / Esc"), false, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_menus(cx);
                                    this.return_to_gallery(cx);
                                })),
                        )
                        .child(menu_divider(palette));
                }
                primary = primary
                    .child(
                        menu_item_row("more-open", "打开图片或 RAW 文件...", Some("Ctrl+O"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.open_file_picker(cx);
                            })),
                    )
                    .child(
                        menu_item_row("more-open-folder", "打开文件夹 (图库模式)...", Some("Ctrl+Shift+O"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.open_folder_picker(cx);
                            })),
                    )
                    .child(menu_divider(palette))
                    .when(in_viewer_image, |m| {
                        m.child(
                            menu_item_row("more-sub-transform", "预览变换 (旋转 / 镜像 / 重置)", None, false, true, palette)
                                .on_hover(cx.listener(move |this, hovered, _, cx| {
                                    if *hovered {
                                        this.open_submenu_directed(ActiveSubmenu::Transform, flip_left, cx);
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_submenu_directed(ActiveSubmenu::Transform, flip_left, cx);
                                })),
                        )
                    })
                    .child(
                        menu_item_row("more-sub-sort", "排序方式", None, false, true, palette)
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                if *hovered {
                                    this.open_submenu_directed(ActiveSubmenu::SortBy, flip_left, cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_submenu_directed(ActiveSubmenu::SortBy, flip_left, cx);
                            })),
                    )
                    .child(
                        menu_item_row("more-sub-decode", "RAW 解码与配对", None, false, true, palette)
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                if *hovered {
                                    this.open_submenu_directed(ActiveSubmenu::DecodeMode, flip_left, cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_submenu_directed(ActiveSubmenu::DecodeMode, flip_left, cx);
                            })),
                    )
                    .child(
                        menu_item_row("more-sub-drag", "拖拽复制目标策略", None, false, true, palette)
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                if *hovered {
                                    this.open_submenu_directed(ActiveSubmenu::DragPolicy, flip_left, cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_submenu_directed(ActiveSubmenu::DragPolicy, flip_left, cx);
                            })),
                    )
                    .child(menu_divider(palette))
                    .when(!self.is_gallery_mode() && self.active_entry().is_some(), |m| {
                        m.child(
                            menu_item_row("more-rename", "重命名文件", Some("F2"), false, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| this.open_rename_modal(cx))),
                        )
                        .child(
                            menu_item_row("more-reveal", "在资源管理器中显示", None, false, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(entry) = this.active_entry() {
                                        let _ = reveal_in_explorer(
                                            entry.path_for_layer(this.state.active_layer),
                                        );
                                    }
                                    this.close_menus(cx);
                                })),
                        )
                    })
                    .child(
                        menu_item_row(
                            "more-theme",
                            match self.config.theme {
                                ThemeMode::Dark => "切换为浅色主题",
                                ThemeMode::Light => "切换为深色暗房主题",
                            },
                            Some("L"),
                            false,
                            false,
                            palette,
                        )
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            if *hovered {
                                this.maybe_close_submenu_on_non_sub_hover(cx);
                            }
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.config.theme = match this.config.theme {
                                ThemeMode::Dark => ThemeMode::Light,
                                ThemeMode::Light => ThemeMode::Dark,
                            };
                            this.persist_config();
                            this.close_menus(cx);
                        })),
                    )
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row("more-shortcuts", "快捷键速查", Some("F1"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_tooltip = None;
                                this.close_menus(cx);
                                this.shortcuts_presence.open();
                                cx.notify();
                            })),
                    )
                    .child(
                        menu_item_row("more-check-update", "检查更新", None, false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_tooltip = None;
                                this.close_menus(cx);
                                this.trigger_manual_update_check(cx);
                            })),
                    )
                    .child(
                        menu_item_row("more-settings", "偏好设置与默认打开方式...", Some("Ctrl+,"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.open_settings_modal(cx))),
                    );
            }
            ActiveMenu::OpenWithMenu => {
                for (i, ed) in self.editors.iter().cloned().enumerate() {
                    let label = if ed.is_pro_raw_editor
                        && self.active_entry().is_some_and(|e| e.has_raw())
                    {
                        format!("{} (传 RAW)", ed.name)
                    } else {
                        ed.name.clone()
                    };
                    primary = primary.child(
                        menu_item_row(("openwith-ed", i), label, None, false, false, palette)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.launch_external_editor(&ed, cx);
                            })),
                    );
                }
                if !self.editors.is_empty() {
                    primary = primary.child(menu_divider(palette));
                }
                primary = primary
                    .child(
                        menu_item_row("openwith-sys", "选择其他系统应用...", None, false, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| this.open_system_open_with(cx))),
                    )
                    .child(
                        menu_item_row("openwith-custom", "添加自定义外部编辑器...", None, false, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| this.pick_custom_editor(cx))),
                    );
            }
            ActiveMenu::SmartToolsPopover => {
                let is_true_raw = self.state.active_layer == ActiveLayer::RawTrueSensor;
                primary = primary
                    .child(
                        menu_item_row("smart-layer", "切换 JPG / 内嵌预览 / 真 RAW", Some("Space"), is_true_raw, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_active_layer(cx);
                                this.close_menus(cx);
                            })),
                    )
                    .child(
                        menu_item_row("smart-peak", "焦点峰值热力图 (Focus Peaking)", Some("P"), self.focus_peaking, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_focus_peaking(cx);
                                this.close_menus(cx);
                            })),
                    )
                    .child(
                        menu_item_row("smart-clip", "高光/暗部溢出警示", Some("E"), self.clipping_warning, false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_clipping_warning(cx);
                                this.close_menus(cx);
                            })),
                    )
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row("smart-2up", "2-Up 双图同步对比 (左钉选/右翻选)", Some("C"), self.state.compare.is_some(), false, palette)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_compare_2up(cx);
                                this.close_menus(cx);
                            })),
                    );
            }
            ActiveMenu::ZoomMenu => {
                let presets: &[(&str, Option<f32>)] = &[
                    ("适应窗口", None),
                    ("25%", Some(0.25)),
                    ("50%", Some(0.50)),
                    ("100% (1:1 实际像素)", Some(1.0)),
                    ("200%", Some(2.0)),
                    ("400%", Some(4.0)),
                    ("800%", Some(8.0)),
                ];
                for (i, (label, val)) in presets.iter().enumerate() {
                    let v = *val;
                    let checked = match v {
                        None => self.zoom_fit_mode,
                        Some(z) => !self.zoom_fit_mode && (self.effective_zoom() - z).abs() < 0.03,
                    };
                    primary = primary.child(
                        menu_item_row(("zoom-preset", i), *label, None, checked, false, palette)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match v {
                                    None => this.zoom_to_fit(cx),
                                    Some(z) => this.set_zoom_target(z, cx),
                                }
                                this.close_menus(cx);
                            })),
                    );
                }
            }
            ActiveMenu::ContextMenu => {
                let is_video = self.current_video_path().is_some();
                let quick_tile = |id: &'static str,
                                  icon: &'static [u8],
                                  label: &'static str,
                                  danger: bool| {
                    let fg = if danger {
                        if palette.is_dark {
                            gpui::rgb(0xFF7B7B)
                        } else {
                            gpui::rgb(0xDC2626)
                        }
                    } else {
                        palette.text_primary
                    };
                    let hover_bg: gpui::Hsla = if danger {
                        with_alpha(palette.danger_hover, if palette.is_dark { 0.24 } else { 0.14 })
                    } else {
                        palette.pill_hover.into()
                    };
                    div()
                        .id(id)
                        .flex_1()
                        .h(px(52.0))
                        .rounded(px(7.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .text_color(fg)
                        .hover(move |s| s.bg(hover_bg))
                        .child(svg_icon(icon, 16.0, fg))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .child(label),
                        )
                };

                // Windows 11 Photos-inspired 4-column top quick-action strip
                let mut quick_bar = div()
                    .w_full()
                    .px(px(2.0))
                    .py(px(2.0))
                    .flex()
                    .items_center()
                    .gap(px(3.0));

                if !is_video {
                    quick_bar = quick_bar
                        .child(
                            quick_tile("ctx-q-copy", icons::ICON_COPY, "复制", false)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy_image_to_clipboard(cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            quick_tile("ctx-q-rotate", icons::ICON_ROTATE_CW, "旋转", false)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                                    this.close_menus(cx);
                                })),
                        );
                } else {
                    quick_bar = quick_bar
                        .child(
                            quick_tile("ctx-q-copypath", icons::ICON_LINK_PATH, "复制路径", false)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(entry) = this.active_entry() {
                                        let p = entry
                                            .path_for_layer(this.state.active_layer)
                                            .display()
                                            .to_string();
                                        if let Ok(mut cb) = arboard::Clipboard::new() {
                                            let _ = cb.set_text(p);
                                            this.show_toast("已复制文件路径到剪贴板", None, cx);
                                        }
                                    }
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            quick_tile("ctx-q-reveal", icons::ICON_FOLDER, "打开位置", false)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(entry) = this.active_entry() {
                                        let _ = reveal_in_explorer(
                                            entry.path_for_layer(this.state.active_layer),
                                        );
                                    }
                                    this.close_menus(cx);
                                })),
                        );
                }

                quick_bar = quick_bar
                    .child(
                        quick_tile("ctx-q-rename", icons::ICON_PENCIL, "重命名", false)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.open_rename_modal(cx))),
                    )
                    .child(
                        quick_tile("ctx-q-delete", icons::ICON_TRASH, "删除", true)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.request_delete_current(cx);
                            })),
                    );

                primary = primary.child(quick_bar).child(menu_divider(palette));

                primary = primary
                    .child(
                        menu_item_row("ctx-back-gallery", "返回图库网格", Some("G / Esc"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.return_to_gallery(cx);
                            })),
                    )
                    .child(menu_divider(palette));

                // Group 1: Save / Open With / Copy Path / Reveal in Explorer
                if !is_video {
                    primary = primary.child(
                        menu_item_row("ctx-save-vis", "另存当前视图...", Some("Ctrl+S"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.save_visible_dialog(cx);
                            })),
                    );
                }
                primary = primary
                    .child(
                        menu_item_row("ctx-sub-openwith", "打开方式", None, false, true, palette)
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                if *hovered {
                                    this.open_submenu_directed(ActiveSubmenu::OpenWith, flip_left, cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_submenu_directed(ActiveSubmenu::OpenWith, flip_left, cx);
                            })),
                    )
                    .when(!is_video, |m| {
                        m.child(
                            menu_item_row("ctx-copy-path", "复制为路径", None, false, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(entry) = this.active_entry() {
                                        let p = entry
                                            .path_for_layer(this.state.active_layer)
                                            .display()
                                            .to_string();
                                        if let Ok(mut cb) = arboard::Clipboard::new() {
                                            let _ = cb.set_text(p);
                                            this.show_toast("已复制文件路径到剪贴板", None, cx);
                                        }
                                    }
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("ctx-reveal", "在资源管理器中显示", None, false, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(entry) = this.active_entry() {
                                        let _ = reveal_in_explorer(
                                            entry.path_for_layer(this.state.active_layer),
                                        );
                                    }
                                    this.close_menus(cx);
                                })),
                        )
                    });

                // Group 2: Transform & 2-Up Compare (images only)
                if !is_video {
                    primary = primary
                        .child(menu_divider(palette))
                        .child(
                            menu_item_row("ctx-sub-transform", "预览变换 (镜像 / 翻转 / 旋转)", None, false, true, palette)
                                .on_hover(cx.listener(move |this, hovered, _, cx| {
                                    if *hovered {
                                        this.open_submenu_directed(ActiveSubmenu::Transform, flip_left, cx);
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_submenu_directed(ActiveSubmenu::Transform, flip_left, cx);
                                })),
                        )
                        .child(
                            menu_item_row("ctx-compare", "2-Up 双图对比", Some("C"), self.state.compare.is_some(), false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_compare_2up(cx);
                                    this.close_menus(cx);
                                })),
                        );
                }

                // Group 3: Filmstrip, Slideshow, File Info (mirroring Windows 11 Photos bottom group)
                primary = primary
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row(
                            "ctx-filmstrip",
                            if self.filmstrip_presence.is_open() {
                                "隐藏电影胶片"
                            } else {
                                "显示电影胶片"
                            },
                            Some("Shift+G"),
                            false,
                            false,
                            palette,
                        )
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            if *hovered {
                                this.maybe_close_submenu_on_non_sub_hover(cx);
                            }
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.video_auto_hid_filmstrip = false;
                            this.adjust_auto_hid_filmstrip = false;
                            this.filmstrip_presence.toggle();
                            this.config.show_filmstrip = this.filmstrip_presence.is_open();
                            this.persist_config();
                            if this.filmstrip_presence.is_open() {
                                this.center_filmstrip_on_active(false);
                            }
                            this.close_menus(cx);
                        })),
                    )
                    .child({
                        let has_multi = self.state.entries.len() > 1;
                        menu_item_row(
                            "ctx-slideshow",
                            if self.slideshow_running {
                                "暂停幻灯片放映"
                            } else {
                                "开始幻灯片放映"
                            },
                            has_multi.then_some("F5"),
                            self.slideshow_running,
                            false,
                            palette,
                        )
                        .when(!has_multi, |el| el.opacity(0.42).cursor_default())
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            if *hovered {
                                this.maybe_close_submenu_on_non_sub_hover(cx);
                            }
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
                                this.close_menus(cx);
                            }))
                        })
                    })
                    .child(
                        menu_item_row("ctx-info", "文件信息与直方图", Some("I"), self.inspector_presence.is_open(), false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_inspector_drawer(cx);
                                this.close_menus(cx);
                            })),
                    );
            }
            ActiveMenu::GallerySortMenu => {
                for (id, label, key) in [
                    ("gal-sort-name", "按文件名 (自然排序)", SortKey::Name),
                    ("gal-sort-mtime", "按修改日期", SortKey::Modified),
                    ("gal-sort-size", "按文件大小", SortKey::Size),
                    ("gal-sort-fmt", "按文件格式", SortKey::Format),
                ] {
                    primary = primary.child(
                        menu_item_row(id, label, None, self.config.sort_key == key, false, palette)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let order = this.config.sort_order;
                                this.apply_sort_preserving_selection(key, order, cx);
                                this.close_menus(cx);
                            })),
                    );
                }
                primary = primary
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row(
                            "gal-sort-asc",
                            "升序 (A → Z / 旧 → 新)",
                            None,
                            self.config.sort_order == SortOrder::Asc,
                            false,
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let key = this.config.sort_key;
                            this.apply_sort_preserving_selection(key, SortOrder::Asc, cx);
                            this.close_menus(cx);
                        })),
                    )
                    .child(
                        menu_item_row(
                            "gal-sort-desc",
                            "降序 (Z → A / 新 → 旧)",
                            None,
                            self.config.sort_order == SortOrder::Desc,
                            false,
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let key = this.config.sort_key;
                            this.apply_sort_preserving_selection(key, SortOrder::Desc, cx);
                            this.close_menus(cx);
                        })),
                    );
            }
            ActiveMenu::GalleryContextMenu => {
                let target_idx = self
                    .gallery
                    .context_target_entry
                    .unwrap_or(self.state.current_index);
                let sel_count = self.gallery.selected_entries.len();
                let is_multi = sel_count > 1 && self.gallery.selected_entries.contains(&target_idx);
                let delete_label = if is_multi {
                    format!("移入回收站 ({sel_count} 项)")
                } else {
                    "移入回收站".to_owned()
                };

                primary = primary
                    .child(
                        menu_item_row("gal-ctx-open", "在查看器中打开", Some("Enter"), false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_menus(cx);
                                this.open_entry_from_gallery(target_idx, None, cx);
                            })),
                    )
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row("gal-ctx-reveal", "在资源管理器中显示", None, false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(entry) = this.state.entries.get(target_idx) {
                                    let _ = reveal_in_explorer(entry.primary_path());
                                }
                                this.close_menus(cx);
                            })),
                    )
                    .child(
                        menu_item_row(
                            "gal-ctx-copy-files",
                            if is_multi {
                                format!("复制文件 ({sel_count} 项)")
                            } else {
                                "复制文件".to_owned()
                            },
                            Some("Ctrl+C"),
                            false,
                            false,
                            palette,
                        )
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            if *hovered {
                                this.maybe_close_submenu_on_non_sub_hover(cx);
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !is_multi {
                                this.gallery.focus_filtered_idx = this
                                    .gallery
                                    .filtered_indices
                                    .iter()
                                    .position(|&i| i == target_idx)
                                    .unwrap_or(this.gallery.focus_filtered_idx);
                            }
                            this.copy_gallery_selection_files(cx);
                            this.close_menus(cx);
                        })),
                    )
                    .child(
                        menu_item_row("gal-ctx-copy-path", "复制文件路径", None, false, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let text = if is_multi {
                                    let mut ids: Vec<usize> =
                                        this.gallery.selected_entries.iter().copied().collect();
                                    ids.sort_unstable();
                                    ids.iter()
                                        .filter_map(|&i| this.state.entries.get(i))
                                        .map(|e| e.primary_path().display().to_string())
                                        .collect::<Vec<_>>()
                                        .join("\r\n")
                                } else {
                                    this.state
                                        .entries
                                        .get(target_idx)
                                        .map(|e| e.primary_path().display().to_string())
                                        .unwrap_or_default()
                                };
                                if !text.is_empty()
                                    && let Ok(mut cb) = arboard::Clipboard::new()
                                {
                                    let _ = cb.set_text(text);
                                    this.show_toast("已复制文件路径到剪贴板", None, cx);
                                }
                                this.close_menus(cx);
                            })),
                    )
                    .when(!is_multi, |m| {
                        m.child(
                            menu_item_row("gal-ctx-rename", "重命名文件", Some("F2"), false, false, palette)
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    if *hovered {
                                        this.maybe_close_submenu_on_non_sub_hover(cx);
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.state.current_index = target_idx;
                                    this.open_rename_modal(cx);
                                })),
                        )
                        .child(
                            menu_item_row("gal-ctx-openwith", "打开方式", None, false, true, palette)
                                .on_hover(cx.listener(move |this, hovered, _, cx| {
                                    if *hovered {
                                        this.open_submenu_directed(
                                            ActiveSubmenu::OpenWith,
                                            flip_left,
                                            cx,
                                        );
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_submenu_directed(
                                        ActiveSubmenu::OpenWith,
                                        flip_left,
                                        cx,
                                    );
                                })),
                        )
                    })
                    .child(menu_divider(palette))
                    .child(
                        menu_item_row_danger("gal-ctx-delete", delete_label, Some("Del"), palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                if *hovered {
                                    this.maybe_close_submenu_on_non_sub_hover(cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_menus(cx);
                                this.request_delete_gallery_selection(cx);
                            })),
                    );
            }
            ActiveMenu::None => {}
        }

        // Secondary animated submenu container sliding smoothly out (flips left on narrow viewports!)
        let has_submenu = self.submenu_presence.should_render() && self.active_submenu != ActiveSubmenu::None;
        let submenu_el = if has_submenu {
            let sp = self.submenu_presence.progress();
            let slide_x = if flip_left {
                (1.0 - sp) * 8.0
            } else {
                (1.0 - sp) * -8.0
            };
            let mut sub = div()
                .id("active-submenu-panel")
                .w(px(submenu_w))
                .when(flip_left, |el| el.mr(px(4.0 + slide_x)))
                .when(!flip_left, |el| el.ml(px(4.0 + slide_x)))
                .p(px(5.0))
                .rounded(px(10.0))
                .overflow_hidden()
                .bg(with_alpha(palette.surface, 0.98 * sp))
                .border_1()
                .border_color(with_alpha(palette.border, sp))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .opacity(sp);

            match self.active_submenu {
                ActiveSubmenu::SortBy => {
                    for (id, label, key) in [
                        ("sort-name", "按文件名 (自然排序)", SortKey::Name),
                        ("sort-mtime", "按修改时间", SortKey::Modified),
                        ("sort-size", "按文件大小", SortKey::Size),
                        ("sort-fmt", "按格式后缀", SortKey::Format),
                    ] {
                        sub = sub.child(
                            menu_item_row(id, label, None, self.config.sort_key == key, false, palette)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let order = this.config.sort_order;
                                    this.apply_sort_preserving_selection(key, order, cx);
                                    this.close_menus(cx);
                                })),
                        );
                    }
                    sub = sub.child(menu_divider(palette)).child(
                        menu_item_row(
                            "sort-order",
                            match self.config.sort_order {
                                SortOrder::Asc => "当前：升序 (点此切换降序)",
                                SortOrder::Desc => "当前：降序 (点此切换升序)",
                            },
                            None,
                            false,
                            false,
                            palette,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let key = this.config.sort_key;
                            let next_order = match this.config.sort_order {
                                SortOrder::Asc => SortOrder::Desc,
                                SortOrder::Desc => SortOrder::Asc,
                            };
                            this.apply_sort_preserving_selection(key, next_order, cx);
                            this.close_menus(cx);
                        })),
                    );
                }
                ActiveSubmenu::DecodeMode => {
                    sub = sub
                        .child(
                            menu_item_row(
                                "dec-pair",
                                "RAW + JPG 同名自动配对",
                                None,
                                self.config.pairing_enabled,
                                false,
                                palette,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.pairing_enabled = !this.config.pairing_enabled;
                                this.persist_config();
                                this.rescan_current_dir(cx);
                                this.close_menus(cx);
                            })),
                        )
                        .child(
                            menu_item_row(
                                "dec-layer",
                                "切换当前照片预览层 (JPG/预览/真RAW)",
                                Some("Space"),
                                self.state.active_layer == ActiveLayer::RawTrueSensor,
                                false,
                                palette,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_active_layer(cx);
                                this.close_menus(cx);
                            })),
                        )
                        .child(
                            menu_item_row(
                                "dec-sticky-raw",
                                "翻图保持真 RAW 模式",
                                None,
                                self.config.sticky_true_raw,
                                false,
                                palette,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.sticky_true_raw = !this.config.sticky_true_raw;
                                this.persist_config();
                                this.close_menus(cx);
                            })),
                        );
                }
                ActiveSubmenu::DragPolicy => {
                    sub = sub
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child("配对 RAW+JPG 拖出复制："),
                        )
                        .child(
                            menu_item_row("drag-p-jpg", "优先复制 JPG 成品", None, self.config.paired_drag_policy == PairedDragPolicy::PreferJpg, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.paired_drag_policy = PairedDragPolicy::PreferJpg;
                                    this.persist_config();
                                    this.show_toast("配对拖出策略：优先复制 JPG", None, cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("drag-p-raw", "优先复制 RAW 原片", None, self.config.paired_drag_policy == PairedDragPolicy::PreferRaw, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.paired_drag_policy = PairedDragPolicy::PreferRaw;
                                    this.persist_config();
                                    this.show_toast("配对拖出策略：优先复制 RAW", None, cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("drag-p-follow", "跟随当前预览层", None, self.config.paired_drag_policy == PairedDragPolicy::FollowActiveLayer, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.paired_drag_policy = PairedDragPolicy::FollowActiveLayer;
                                    this.persist_config();
                                    this.show_toast("配对拖出策略：跟随当前预览层", None, cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("drag-p-both", "同时复制 RAW + JPG 双文件", None, self.config.paired_drag_policy == PairedDragPolicy::BothFiles, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.paired_drag_policy = PairedDragPolicy::BothFiles;
                                    this.persist_config();
                                    this.show_toast("配对拖出策略：RAW + JPG 双文件", None, cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(menu_divider(palette))
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child("独立 RAW 拖出复制："),
                        )
                        .child(
                            menu_item_row("drag-s-raw", "复制原 RAW 文件", None, self.config.standalone_raw_drag_policy == StandaloneRawDragPolicy::OriginalRaw, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.standalone_raw_drag_policy = StandaloneRawDragPolicy::OriginalRaw;
                                    this.persist_config();
                                    this.show_toast("独立 RAW 拖出：复制原 RAW", None, cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("drag-s-jpg", "提取并复制内嵌高清 JPG", None, self.config.standalone_raw_drag_policy == StandaloneRawDragPolicy::ExtractEmbeddedJpg, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.config.standalone_raw_drag_policy = StandaloneRawDragPolicy::ExtractEmbeddedJpg;
                                    this.persist_config();
                                    this.show_toast("独立 RAW 拖出：自动导出内嵌 JPG", None, cx);
                                    this.close_menus(cx);
                                })),
                        );
                }
                ActiveSubmenu::Transform => {
                    sub = sub
                        .child(
                            menu_item_row("sub-rot-cw", "顺时针旋转 90°", Some("R"), false, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_transform_action(|t| t.rotate_cw(), "rotate", cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("sub-rot-ccw", "逆时针旋转 90°", Some("Shift+R"), false, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_transform_action(|t| t.rotate_ccw(), "rotate", cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("sub-flip-h", "水平镜像", Some("H"), self.state.transform.flip_h, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_transform_action(|t| t.toggle_flip_h(), "flip_h", cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(
                            menu_item_row("sub-flip-v", "垂直翻转", Some("V"), self.state.transform.flip_v, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_transform_action(|t| t.toggle_flip_v(), "flip_v", cx);
                                    this.close_menus(cx);
                                })),
                        )
                        .child(menu_divider(palette))
                        .child(
                            menu_item_row("sub-reset", "重置变换", Some("Ctrl+0"), false, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_transform_action(|t| t.reset(), "reset", cx);
                                    this.close_menus(cx);
                                })),
                        );
                }
                ActiveSubmenu::OpenWith => {
                    let target_entry = if self.active_menu == ActiveMenu::GalleryContextMenu {
                        self.gallery
                            .context_target_entry
                            .and_then(|i| self.state.entries.get(i))
                            .or_else(|| self.active_entry())
                    } else {
                        self.active_entry()
                    };
                    let has_raw = target_entry.is_some_and(|e| e.has_raw());
                    let gal_target_idx = (self.active_menu == ActiveMenu::GalleryContextMenu)
                        .then_some(self.gallery.context_target_entry)
                        .flatten();
                    for (i, ed) in self.editors.iter().cloned().enumerate() {
                        let label = if ed.is_pro_raw_editor && has_raw {
                            format!("{} (传 RAW)", ed.name)
                        } else {
                            ed.name.clone()
                        };
                        sub = sub.child(
                            menu_item_row(("ctx-ed", i), label, None, false, false, palette)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(idx) = gal_target_idx {
                                        this.state.current_index = idx;
                                    }
                                    this.launch_external_editor(&ed, cx);
                                })),
                        );
                    }
                    if !self.editors.is_empty() {
                        sub = sub.child(menu_divider(palette));
                    }
                    sub = sub
                        .child(
                            menu_item_row("ctx-sys-open", "选择其他系统应用...", None, false, false, palette)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(idx) = gal_target_idx {
                                        this.state.current_index = idx;
                                    }
                                    this.open_system_open_with(cx);
                                })),
                        )
                        .child(
                            menu_item_row("ctx-custom-ed", "添加自定义外部编辑器...", None, false, false, palette)
                                .on_click(cx.listener(|this, _, _, cx| this.pick_custom_editor(cx))),
                        );
                }
                ActiveSubmenu::None => {}
            }
            Some(sub)
        } else {
            None
        };

        let container_left = if flip_left && has_submenu {
            (anchor_x - submenu_w - 4.0).max(8.0)
        } else {
            anchor_x
        };

        // Fullscreen transparent click-catcher dismisses menus smoothly when clicking outside
        div()
            .id("menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_menus(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_menus(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_menus(cx);
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(container_left))
                    .when(is_bottom_anchored, |el| el.bottom(px(52.0 - offset_y)))
                    .when(!is_bottom_anchored, |el| el.top(px(anchor_y + offset_y)))
                    .flex()
                    .when(flip_left && has_submenu, |el| el.flex_row_reverse())
                    .items_start()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(primary)
                    .when_some(submenu_el, |el, s| el.child(s)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::clamp_context_menu_top;

    #[test]
    fn context_menu_flips_upward_and_never_clips_bottom_edge() {
        let vp_h = 820.0;
        let menu_h = 496.0;
        // Click near top -> opens downward at click Y
        assert_eq!(clamp_context_menu_top(120.0, menu_h, vp_h), 120.0);
        // Click in lower middle (y = 400, previously clipped!) -> clamped safely above bottom margin
        let mid_y = clamp_context_menu_top(400.0, menu_h, vp_h);
        assert!(mid_y >= 52.0 && mid_y + menu_h <= vp_h - 12.0 + 0.01);
        // Click near bottom (y = 740) -> flips cleanly upward above cursor
        let bot_y = clamp_context_menu_top(740.0, menu_h, vp_h);
        assert_eq!(bot_y, 740.0 - menu_h);
        assert!(bot_y >= 52.0 && bot_y + menu_h <= vp_h - 12.0);
    }
}
