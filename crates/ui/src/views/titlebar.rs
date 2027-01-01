//! 46px unified custom frameless Fluent titlebar & toolbar:
//! - Logically grouped controls separated by subtle 1px dividers (Open | Transform | Danger/File | More)
//! - Every icon carries a live Chinese hover Tooltip + shortcut badge
//! - Center filename + `N / Total` index pill is a genuine Windows window-drag area (zero hijack)
//! - Clean disabled states when empty or viewing video; destructive Trash visually separated.

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, WindowControlArea, div, px};

use crate::app::{ActiveMenu, LumaViewApp};
use crate::components::button::{
    danger_icon_button, icon_button, icon_button_disabled, pill_button_disabled, svg_icon,
    toolbar_divider,
};
use crate::icons;
use crate::theme::ThemePalette;

impl LumaViewApp {
    pub(crate) fn render_titlebar(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_photo = self.active_entry().is_some();
        let is_video = self.current_video_path().is_some();
        let can_transform = has_photo && !is_video;
        let has_transform = !self.state.transform.is_identity();
        let entry = self.active_entry().cloned();
        let title_text = self
            .active_layer_display_info()
            .map(|(name, _, _)| name)
            .unwrap_or_else(|| "LumaView — 拖入图片/视频或按 Ctrl+O 打开".to_owned());
        let badge_text = entry.as_ref().map(|e| e.badge_label());
        let brand_dot = self.active_brand_dot();
        let total = self.state.entries.len();
        let index_badge = (total > 0).then(|| format!("{} / {}", self.state.current_index + 1, total));

        let left_cluster = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(2.0))
            .pl(px(10.0))
            // Open File / Folder
            .child(
                icon_button("btn-open-file", icons::ICON_FOLDER, false, palette)
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "打开图片 / 视频", Some("Ctrl+O"), cx);
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_file_picker(cx);
                    })),
            )
            // Adjust drawer toggle (unified monochrome icon_button matching sibling toolbar icons,
            // with subtle 4px corner dot when photo carries active adjustments while drawer is closed)
            .child({
                let has_edits = can_transform && !self.adjustment.params().is_identity();
                let drawer_open = self.adjust_presence.is_open();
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
                })
            })
            .child(toolbar_divider(palette))
            // Image Transform Group (disabled cleanly on video or empty canvas)
            .child(
                icon_button_disabled(
                    "btn-rotate-ccw",
                    icons::ICON_ROTATE_CCW,
                    false,
                    !can_transform,
                    palette,
                )
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.set_hover_tooltip(
                        *hovered,
                        if is_video { "视频暂不支持旋转" } else { "逆时针旋转 90°" },
                        (!is_video).then_some("Shift+R"),
                        cx,
                    );
                }))
                .when(can_transform, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.apply_transform_action(|t| t.rotate_ccw(), "rotate", cx);
                    }))
                }),
            )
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
                        if is_video { "视频暂不支持旋转" } else { "顺时针旋转 90°" },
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
            .child(
                icon_button_disabled(
                    "btn-flip-h",
                    icons::ICON_FLIP_H,
                    self.state.transform.flip_h,
                    !can_transform,
                    palette,
                )
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.set_hover_tooltip(
                        *hovered,
                        if is_video { "视频暂不支持镜像" } else { "水平镜像" },
                        (!is_video).then_some("H"),
                        cx,
                    );
                }))
                .when(can_transform, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.apply_transform_action(|t| t.toggle_flip_h(), "flip_h", cx);
                    }))
                }),
            )
            .child(
                icon_button_disabled(
                    "btn-flip-v",
                    icons::ICON_FLIP_V,
                    self.state.transform.flip_v,
                    !can_transform,
                    palette,
                )
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.set_hover_tooltip(
                        *hovered,
                        if is_video { "视频暂不支持翻转" } else { "垂直翻转" },
                        (!is_video).then_some("V"),
                        cx,
                    );
                }))
                .when(can_transform, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.apply_transform_action(|t| t.toggle_flip_v(), "flip_v", cx);
                    }))
                }),
            )
            .when(can_transform && has_transform, |el| {
                el.child(
                    icon_button("btn-reset-transform", icons::ICON_RESET, false, palette)
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.set_hover_tooltip(*hovered, "重置预览变换", Some("Ctrl+0"), cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.apply_transform_action(|t| t.reset(), "reset", cx);
                        })),
                )
            })
            .child(
                icon_button_disabled(
                    "btn-save-visible",
                    icons::ICON_SAVE,
                    false,
                    !can_transform,
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "另存当前视图", Some("Ctrl+S"), cx);
                }))
                .when(can_transform, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.save_visible_dialog(cx);
                    }))
                }),
            )
            .child(toolbar_divider(palette))
            // Dedicated Drag-Out File Copy handle (clear file-copy icon + tooltip)
            .child(
                icon_button_disabled(
                    "btn-drag-copy",
                    icons::ICON_DRAG_COPY,
                    false,
                    !has_photo,
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(
                        *hovered,
                        "按住拖向任意文件夹复制文件",
                        Some("Alt+拖拽"),
                        cx,
                    );
                }))
                .when(has_photo, |el| {
                    el.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                            if let Some(entry) = this.active_entry().cloned() {
                                this.pending_drag_out = Some((
                                    entry,
                                    (f32::from(ev.position.x), f32::from(ev.position.y)),
                                ));
                            }
                        }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pending_drag_out = None;
                        this.show_toast(
                            "按住此按钮（或在画布/缩略图向上拖）拖到文件夹即可复制文件",
                            None,
                            cx,
                        );
                    }))
                }),
            )
            // Visually isolated Danger Delete button -> opens safe confirmation modal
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
            // Overflow ••• Menu
            .child(
                icon_button(
                    "btn-more-menu",
                    icons::ICON_MORE,
                    self.active_menu == ActiveMenu::MoreMenu && self.menu_presence.is_open(),
                    palette,
                )
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "更多操作与设置", Some("Ctrl+,"), cx);
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_menu(ActiveMenu::MoreMenu, cx);
                })),
            );

        // Center area: TRUE native Windows window-drag surface with truncated filename + N/Total counter!
        let mut center_title = div()
            .id("title-filename-strip")
            .min_w_0()
            .max_w(px(460.0))
            .px(px(10.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(7.0))
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag);

        if let Some(dot) = brand_dot {
            center_title = center_title.child(
                div()
                    .size(px(7.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(dot),
            );
        }
        center_title = center_title.child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.5))
                .text_color(palette.text_primary)
                .child(title_text),
        );
        if let Some(b) = badge_text {
            center_title = center_title.child(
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
            center_title = center_title.child(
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

        let right_cluster = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            // [打开方式 ⌄] — cleanly disabled when empty (never hijacks into Open File dialog!)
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
                .on_hover(cx.listener(|this, hovered, _, cx| {
                    this.set_hover_tooltip(*hovered, "使用外部修图软件 / 播放器打开", None, cx);
                }))
                .when(has_photo, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.open_menu(ActiveMenu::OpenWithMenu, cx);
                    }))
                }),
            )
            // Native-feel Windows caption controls (Min / Max / Close) with generous separation
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.0))
                    .ml(px(6.0))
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
                            .hover({
                                let h = palette.pill_hover;
                                move |s| s.bg(h)
                            })
                            .on_click(|_, window, _| window.zoom_window())
                            .child(svg_icon(icons::ICON_WIN_MAX, 12.0, palette.text_primary)),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .window_control_area(WindowControlArea::Close)
                            .w(px(46.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover({
                                let danger = palette.danger_hover;
                                move |s| s.bg(danger)
                            })
                            .on_click(|_, window, _| window.remove_window())
                            .child(svg_icon(icons::ICON_WIN_CLOSE, 13.0, palette.text_primary)),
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
            .border_b_1()
            .border_color(palette.border_subtle)
            .child(left_cluster)
            .child(
                div()
                    .flex_1()
                    .min_w(px(64.0))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .window_control_area(WindowControlArea::Drag)
                    .child(center_title),
            )
            .child(right_cluster)
    }
}
