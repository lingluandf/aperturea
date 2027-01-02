//! Animated Grouped Keyboard Shortcuts Quick-Reference Modal (`F1` / `?`).
//! Categorized cleanly into 4 intuitive sections with scroll safety on compact windows.

use gpui::prelude::*;
use gpui::{Context, MouseButton, div, px};

use crate::app::LumaViewApp;
use crate::components::button::icon_button;
use crate::icons;
use crate::theme::{ThemePalette, with_alpha};

const GROUPS_LEFT: &[(&str, &[(&str, &str)])] = &[
    (
        "图库网格与文件夹",
        &[
            ("在图库与单图查看器间切换", "G / 顶栏分段开关"),
            ("打开图片进入查看器", "单击缩略图 / Enter / Space"),
            ("拖出复制单张或多选文件到桌面", "按住任意卡片直接拖动"),
            ("复制选中文件到系统剪贴板", "Ctrl+C（可直接 Ctrl+V 粘贴）"),
            ("从查看器返回图库（自动定位）", "Esc / G / 鼠标侧键后退"),
            ("打开文件夹（图库模式）", "Ctrl+Shift+O"),
            ("调节图库缩略图大小", "Ctrl+滚轮 / Ctrl+± / Ctrl+0"),
            ("多选 / 连选 / 全选 / 框选", "Ctrl+点 / Shift+点 / Ctrl+A / 空白拖拽"),
            ("文件夹历史前进 / 后退", "Alt+← / Alt+→ / 侧键"),
            ("键入文件名快速定位", "直接输入字母或数字"),
        ],
    ),
    (
        "浏览与胶片条",
        &[
            ("上一张 / 下一张（0ms 硬切）", "← / →"),
            ("快速翻页（同上 / 下）", "PageUp / PageDown"),
            ("跳至首张 / 末张", "Home / End"),
            ("显示 / 隐藏底部胶片条", "Shift+G"),
            ("底部缩略图快速浏览", "左右拖拽 / 滚轮 / 进度条"),
            ("开启 / 暂停自动幻灯片", "F5"),
            ("沉浸全屏查看", "F11"),
        ],
    ),
    (
        "缩放与平移",
        &[
            ("指针锚点平滑缩放", "滚轮 / 触控板"),
            ("平滑放大 / 缩小", "+ / -"),
            ("适应窗口 / 100% 切换", "0 / 1 / 双击 / 中键"),
            ("放大后平移（带轻惯性与回弹）", "左键拖动"),
            ("双图同步对比 (左钉选/右翻选)", "C"),
        ],
    ),
];

const GROUPS_RIGHT: &[(&str, &[(&str, &str)])] = &[
    (
        "调色与 AI 修图",
        &[
            ("打开 / 关闭专业调色面板", "A"),
            ("对比原图 / 恢复调色预览", "\\"),
            ("撤销 / 重做调色步骤", "Ctrl+Z / Ctrl+Y"),
            ("另存全分辨率调色副本", "Ctrl+S"),
        ],
    ),
    (
        "视频播放",
        &[
            ("播放 / 暂停", "Space / 单击画面"),
            ("快进 / 快退 10 秒", "↑ / ↓"),
            ("静音 / 恢复音量", "M"),
            ("视频双击全屏", "双击画面"),
            ("零延迟拖动定位", "拖动进度条"),
        ],
    ),
    (
        "图像与文件操作",
        &[
            ("切换 JPG / 内嵌预览 / 真 RAW", "Space / T"),
            ("旋转 90°（顺 / 逆时针）", "R / Shift+R"),
            ("水平镜像 / 垂直翻转 / 重置", "H / V / Ctrl+0"),
            ("峰值对焦 / 过曝警示 / 信息栏", "P / E / I"),
            ("打开文件 / 复制图像", "Ctrl+O / Ctrl+C"),
            ("重命名 / 移入回收站", "F2 / Del"),
            ("拖出复制文件到文件夹", "画布拖 / 缩略图上拖 / Alt+拖"),
            ("深浅主题（查看器）/ 偏好设置", "L / Ctrl+,"),
        ],
    ),
];

impl LumaViewApp {
    pub(crate) fn render_shortcuts_modal(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.shortcuts_presence.progress();
        let slide_y = (1.0 - p) * 14.0;
        let max_h = (self.viewport_size.1 - 64.0).max(320.0);

        let render_group = |title: &'static str, rows: &[(&'static str, &'static str)]| {
            let mut box_el = div().flex().flex_col().gap(px(2.0)).mb(px(10.0)).child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.accent)
                    .pb(px(4.0))
                    .child(title),
            );
            for (label, keys) in rows {
                box_el = box_el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .py(px(4.0))
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_primary)
                                .child(*label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(palette.surface_elevated)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .text_size(px(11.0))
                                .text_color(palette.text_secondary)
                                .child(*keys),
                        ),
                );
            }
            box_el
        };

        div()
            .id("shortcuts-modal-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(with_alpha(palette.backdrop, p))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.shortcuts_presence.close();
                    cx.notify();
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("shortcuts-modal-card")
                    .w(px(720.0))
                    .max_w(px((self.viewport_size.0 - 40.0).max(360.0)))
                    .max_h(px(max_h))
                    .mt(px(slide_y))
                    .p(px(18.0))
                    .rounded(px(14.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .shadow_lg()
                    .opacity(p)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .text_color(palette.text_primary)
                                            .child("快捷键速查"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(palette.text_secondary)
                                            .child("按 F1、? 或 Esc 关闭"),
                                    ),
                            )
                            .child(
                                icon_button(
                                    "btn-x-shortcuts",
                                    icons::ICON_WIN_CLOSE,
                                    false,
                                    palette,
                                )
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    this.set_hover_tooltip(*hovered, "关闭快捷键速查", Some("Esc"), cx);
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.shortcuts_presence.close();
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .id("shortcuts-scroll-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .gap(px(24.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .children(GROUPS_LEFT.iter().map(|(t, r)| render_group(t, r))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .children(GROUPS_RIGHT.iter().map(|(t, r)| render_group(t, r))),
                            ),
                    ),
            )
    }
}
