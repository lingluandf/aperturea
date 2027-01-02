//! Animated right-sliding EXIF, Camera MakerNotes color recipe & layered RGB/Luma Histogram drawer:
//! - Vertically scrollable body (never clips EXIF rows on compact windows)
//! - Header close `×` button + clean truncated values
//! - True multi-channel RGB + Luma histogram (neutral gray/B&W photos stay crisp neutral, never solid red!)

use gpui::prelude::*;
use gpui::{Context, div, px, rgb};
use lumaview_core::state::ComparePane;
use lumaview_platform_win::display::reveal_in_explorer;

use crate::app::{LumaViewApp, format_file_size, format_video_clock};
use crate::components::button::{icon_button, svg_icon};
use crate::icons;
use crate::motion::MotionToken;
use crate::theme::{ThemePalette, with_alpha};

impl LumaViewApp {
    pub(crate) fn render_inspector(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.inspector_presence.progress();
        let outer_w = 326.0 * p;
        let slide_x = (1.0 - p) * MotionToken::Drawer.max_offset_px();

        let viewing_left = self
            .state
            .compare
            .is_some_and(|c| c.focused == ComparePane::Left);
        let entry = self.active_entry();
        let analysis = if viewing_left {
            self.compare_left_metadata.as_ref()
        } else {
            self.current_metadata.as_ref()
        };
        let active_photo = if viewing_left {
            self.compare_left_photo.as_ref()
        } else {
            self.current_photo.as_ref()
        };

        let is_video = entry.is_some_and(|e| e.is_video());
        let header_title = if is_video { "视频信息" } else { "信息" };

        // Two-tone elevated floating card header (matching Windows 11 Photos info card)
        let header = div()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(11.0))
            .bg(palette.surface_elevated)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when_some(self.active_brand_dot(), |el, dot| {
                        el.child(div().size(px(8.0)).rounded_full().bg(dot))
                    })
                    .child(
                        div()
                            .text_size(px(14.5))
                            .text_color(palette.text_primary)
                            .child(header_title),
                    ),
            )
            .child(
                icon_button("btn-x-inspector", icons::ICON_WIN_CLOSE, false, palette)
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "关闭信息卡", Some("I"), cx);
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_inspector_drawer(cx);
                    })),
            );

        let mut scroll_body = div()
            .id("inspector-scroll-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.0))
            .pt(px(12.0))
            .pb(px(18.0))
            .flex()
            .flex_col()
            .gap(px(12.0));

        // 4-column quick-action strip at top of Info Card (matching Windows 11 Photos!)
        if entry.is_some() {
            let action_tile = |id: &'static str, icon: &'static [u8], label: &'static str, disabled: bool| {
                let fg = if disabled {
                    palette.text_muted
                } else {
                    palette.text_primary
                };
                let hover_bg = palette.pill_hover;
                div()
                    .id(id)
                    .flex_1()
                    .py(px(7.0))
                    .px(px(2.0))
                    .rounded(px(7.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .when(!disabled, |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                    })
                    .when(disabled, |el| el.opacity(0.38))
                    .child(svg_icon(icon, 15.0, fg))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(if disabled {
                                palette.text_muted
                            } else {
                                palette.text_secondary
                            })
                            .child(label),
                    )
            };

            scroll_body = scroll_body.child(
                div()
                    .w_full()
                    .pb(px(10.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        action_tile("insp-act-rename", icons::ICON_PENCIL, "重命名", false)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "重命名当前文件", Some("F2"), cx);
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.open_rename_modal(cx))),
                    )
                    .child(
                        action_tile("insp-act-copypath", icons::ICON_LINK_PATH, "复制路径", false)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "复制文件完整路径到剪贴板", None, cx);
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(e) = this.active_entry() {
                                    let p = e
                                        .path_for_layer(this.state.active_layer)
                                        .display()
                                        .to_string();
                                    if let Ok(mut cb) = arboard::Clipboard::new() {
                                        let _ = cb.set_text(p);
                                        this.show_toast("已复制文件路径到剪贴板", None, cx);
                                    }
                                }
                            })),
                    )
                    .child(
                        action_tile("insp-act-reveal", icons::ICON_FOLDER, "打开位置", false)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "在 Windows 资源管理器中定位此文件", None, cx);
                            }))
                            .on_click(cx.listener(|this, _, _, _cx| {
                                if let Some(e) = this.active_entry() {
                                    let _ = reveal_in_explorer(
                                        e.path_for_layer(this.state.active_layer),
                                    );
                                }
                            })),
                    )
                    .child(
                        action_tile("insp-act-save", icons::ICON_SAVE, "另存为", is_video)
                            .on_hover(cx.listener(move |this, hovered, _, cx| {
                                this.set_hover_tooltip(
                                    *hovered,
                                    if is_video {
                                        "视频暂不支持另存为图片"
                                    } else {
                                        "无损导出全分辨率副本"
                                    },
                                    (!is_video).then_some("Ctrl+S"),
                                    cx,
                                );
                            }))
                            .when(!is_video, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| {
                                    this.save_visible_dialog(cx);
                                }))
                            }),
                    ),
            );
        }

        // 2-Up Side-by-Side Sharpness summary when compare mode is active
        if let Some(cmp) = self.state.compare {
            let left_name = self
                .state
                .entries
                .get(cmp.left_index)
                .map(|e| e.display_name().to_owned())
                .unwrap_or_else(|| "左图".into());
            let right_name = self
                .state
                .entries
                .get(cmp.right_index)
                .map(|e| e.display_name().to_owned())
                .unwrap_or_else(|| "右图".into());
            let ls = self
                .compare_left_metadata
                .as_ref()
                .map(|m| m.sharpness)
                .unwrap_or(0.0);
            let rs = self
                .current_metadata
                .as_ref()
                .map(|m| m.sharpness)
                .unwrap_or(0.0);
            let diff = rs - ls;
            let winner = if diff.abs() < 0.5 {
                "锐度接近".to_owned()
            } else if diff > 0.0 {
                format!("右图更锐 (+{diff:.1})")
            } else {
                format!("左图更锐 (+{:.1})", -diff)
            };
            scroll_body = scroll_body.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.canvas_bg)
                    .border_1()
                    .border_color(palette.accent)
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.5))
                            .text_color(palette.accent)
                            .child("2-Up 锐度对比")
                            .child(winner),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(div().min_w_0().truncate().child(format!("左: {left_name}")))
                            .child(div().flex_shrink_0().child(format!("{ls:.1}"))),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(div().min_w_0().truncate().child(format!("右: {right_name}")))
                            .child(div().flex_shrink_0().child(format!("{rs:.1}"))),
                    ),
            );
        }

        // True Layered RGB + Luminance Histogram (synced live with adjusted display pixels!)
        let effective_hist = if !viewing_left {
            self.live_histogram
                .as_deref()
                .or_else(|| analysis.map(|a| &a.histogram))
        } else {
            analysis.map(|a| &a.histogram)
        };
        if let Some(hist) = effective_hist {
            let sharpness = analysis.map(|a| a.sharpness);
            let max_val = hist.max_bin.max(1) as f32;
            let mut bars = div()
                .h(px(86.0))
                .w_full()
                .px(px(6.0))
                .pt(px(8.0))
                .pb(px(4.0))
                .rounded(px(8.0))
                .bg(palette.canvas_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_end()
                .gap(px(1.0));

            let luma_fill = if palette.is_dark {
                with_alpha(rgb(0xE2E8F0), 0.34)
            } else {
                with_alpha(rgb(0x475569), 0.28)
            };

            for bucket in 0..64 {
                let b_start = bucket * 4;
                let r_avg = (hist.r[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;
                let g_avg = (hist.g[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;
                let b_avg = (hist.b[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;
                let l_avg = (hist.luma[b_start..b_start + 4].iter().sum::<u32>() as f32) / 4.0;

                let h_r = ((r_avg / max_val).sqrt() * 68.0).clamp(0.0, 68.0);
                let h_g = ((g_avg / max_val).sqrt() * 68.0).clamp(0.0, 68.0);
                let h_b = ((b_avg / max_val).sqrt() * 68.0).clamp(0.0, 68.0);
                let h_l = ((l_avg / max_val).sqrt() * 68.0).clamp(1.0, 68.0);

                // Sort RGB layers tallest-first so shorter channels remain visible in front,
                // and overlay crisp luminance base so B&W / neutral photos render balanced silver-gray.
                let mut channels = [
                    (h_r, with_alpha(rgb(0xEF4444), 0.42)),
                    (h_g, with_alpha(rgb(0x22C55E), 0.42)),
                    (h_b, with_alpha(rgb(0x3B82F6), 0.45)),
                ];
                channels.sort_by(|a, b| b.0.total_cmp(&a.0));

                let is_neutral = (h_r - h_g).abs() < 2.0 && (h_g - h_b).abs() < 2.0;
                let mut col = div().flex_1().h(px(70.0)).relative();
                if is_neutral {
                    col = col.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(h_l))
                            .rounded_t(px(1.0))
                            .bg(with_alpha(palette.text_secondary, 0.65)),
                    );
                } else {
                    col = col.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(h_l))
                            .rounded_t(px(1.0))
                            .bg(luma_fill),
                    );
                    for (ch_h, ch_col) in channels {
                        if ch_h >= 1.0 {
                            col = col.child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(ch_h))
                                    .rounded_t(px(1.0))
                                    .bg(ch_col),
                            );
                        }
                    }
                }
                bars = bars.child(col);
            }

            scroll_body = scroll_body.child(bars).when_some(sharpness, |el, sharp| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child("拉普拉斯锐度评分")
                        .child(
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.accent_soft)
                                .text_color(palette.accent)
                                .child(format!("{sharp:.1}")),
                        ),
                )
            });
        }

        // Vendor Color Recipe pill
        if let Some(meta) = analysis.map(|a| &a.metadata)
            && let Some(recipe) = &meta.color_recipe
        {
            scroll_body = scroll_body.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.pill_bg)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(palette.text_secondary)
                            .child(recipe.label.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.accent)
                            .child(recipe.value.clone()),
                    ),
            );
        }

        // EXIF Metadata table with safe horizontal truncation
        let info_row = |k: &'static str, v: String| {
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .py(px(4.0))
                .border_b_1()
                .border_color(palette.border_subtle)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(k),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(palette.text_primary)
                        .child(v),
                )
        };

        let mut rows = div().flex().flex_col().gap(px(1.0));
        if let Some(e) = entry {
            let full_path = e
                .path_for_layer(self.state.active_layer)
                .to_path_buf();
            let folder_display = full_path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| full_path.display().to_string());

            // Filename block with inline pencil rename button (matching Windows 11 Photos!)
            rows = rows
                .child(
                    div()
                        .w_full()
                        .py(px(5.0))
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(palette.text_muted)
                                        .child("文件名"),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(palette.text_primary)
                                        .child(e.display_name().to_owned()),
                                ),
                        )
                        .child(
                            div()
                                .id("insp-inline-rename")
                                .flex_shrink_0()
                                .size(px(26.0))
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
                                    this.set_hover_tooltip(*hovered, "重命名文件", Some("F2"), cx);
                                }))
                                .on_click(cx.listener(|this, _, _, cx| this.open_rename_modal(cx)))
                                .child(svg_icon(icons::ICON_PENCIL, 13.5, palette.text_secondary)),
                        ),
                )
                .child(info_row("格式", e.badge_label()))
                .child(info_row("体积", format_file_size(e.size_bytes)));

            // Clickable accent-blue folder location link (opens Explorer highlighting this file!)
            let reveal_target = full_path.clone();
            rows = rows.child(
                div()
                    .w_full()
                    .py(px(6.0))
                    .border_b_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child("文件夹位置"),
                    )
                    .child(
                        div()
                            .id("insp-folder-link")
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(palette.accent)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "点击在资源管理器中定位文件", None, cx);
                            }))
                            .on_click(move |_, _, _| {
                                let _ = reveal_in_explorer(&reveal_target);
                            })
                            .child(folder_display),
                    ),
            );
        }
        if let Some(p) = active_photo {
            rows = rows.child(info_row(
                "分辨率",
                format!(
                    "{} × {}",
                    p.display_frame.orig_width, p.display_frame.orig_height
                ),
            ));
        }
        if entry.is_some_and(|e| e.is_video())
            && let Some(probe) = self.video_player.probe_info()
        {
            rows = rows
                .child(info_row("视频编码", probe.codec_name.to_ascii_uppercase()))
                .child(info_row("帧率", format!("{:.2} fps", probe.fps)));
            if let Some(dur) = probe.duration_ms {
                rows = rows.child(info_row("时长", format_video_clock(dur)));
            }
            rows = rows.child(info_row(
                "音轨",
                if probe.audio_streams > 0 {
                    format!("{} 轨音频", probe.audio_streams)
                } else {
                    "无音轨".into()
                },
            ));
        }
        if let Some(m) = analysis.map(|a| &a.metadata) {
            if let Some(make) = &m.camera_make {
                rows = rows.child(info_row("厂商", make.clone()));
            }
            if let Some(model) = &m.camera_model {
                rows = rows.child(info_row("机身", model.clone()));
            }
            if let Some(lens) = &m.lens_model {
                rows = rows.child(info_row("镜头", lens.clone()));
            }
            if let Some(fl) = &m.focal_length_mm {
                rows = rows.child(info_row("焦距", fl.clone()));
            }
            if let Some(ap) = &m.aperture {
                rows = rows.child(info_row("光圈", ap.clone()));
            }
            if let Some(sh) = &m.shutter_speed {
                rows = rows.child(info_row("快门", sh.clone()));
            }
            if let Some(iso) = m.iso {
                rows = rows.child(info_row("ISO", iso.to_string()));
            }
            if let Some(ev) = &m.exposure_bias {
                rows = rows.child(info_row("曝光补偿", ev.clone()));
            }
            if let Some(dt) = &m.date_taken {
                rows = rows.child(info_row("拍摄时间", dt.clone()));
            }
        }
        scroll_body = scroll_body.child(rows);

        // Floating rounded card inside darkroom canvas backdrop (matching Windows 11 Photos)
        let card = div()
            .w(px(310.0))
            .h_full()
            .ml(px(slide_x))
            .rounded(px(10.0))
            .overflow_hidden()
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .opacity(p)
            .child(header)
            .child(scroll_body);

        div()
            .id("inspector-drawer")
            .w(px(outer_w))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(palette.canvas_bg)
            .pl(px(6.0))
            .pr(px(10.0))
            .py(px(10.0))
            .child(card)
    }
}
