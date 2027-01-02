//! Plan-A Humane Desktop Color Adjustment Studio:
//! - Single-row 44px header (`[AI 大师 | 滤镜库 | 精调]` + `[⚙]` + `[✕]`) — zero stacked bloat
//! - Canvas-bottom floating Compare / Undo / Redo / Reset pill (eyes stay directly on the photo!)
//! - Tab 1 `AI 大师`: NPU/DirectML-GPU 3-preset Full-Tool AI Retouch Agent + in-place intensity/optics
//!   + filterless Natural AI Retouch + optional collapsible Cloud Vision prompt
//! - Tab 2 `滤镜库`: PINNED non-scrolling active filter strength/optics bar above the 2-col live grid
//! - Tab 3 `精调`: Photography-first grouping (`光影` 6 core sliders open on 1 screen, `色彩`/`细节`/`曲线`/`HSL与分色` clean)
//! - Single-row 46px footer (`[子目录 · JPG ▾]` upward popover + single `[保存副本]` primary CTA)

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    Context, ElementInputHandler, MouseButton, MouseDownEvent, ObjectFit, PathBuilder, Point,
    canvas, div, img, point, px, rgb,
};
use lumaview_adjust::ai_prompt::AI_STYLE_PRESETS;
use lumaview_adjust::{
    ALL_HSL_CHANNELS, BUILTIN_FILM_STOCKS, CurveChannel, FilmBrand, film_display_name,
    find_builtin_film, sample_monotone_curve_lut,
};
use lumaview_codec::analyze::HistogramData;
use lumaview_core::config::{AdjustmentExportFormat, AdjustmentSaveMode};

use crate::adjustment::{
    AI_SPATIAL_SLIDERS, AdjustDrawerTab, AdjustmentAction, AdjustmentSection,
    AdjustmentSliderSpec, COLOR_SLIDERS, CurvePreset, DETAIL_SLIDERS, FILM_OPTICS_SLIDERS,
    FilmFilterCategory, LIGHT_SLIDERS, SPLIT_TONING_SLIDERS, SliderRailStyle, hsl_sliders_for,
};
use crate::app::{ActiveTextInput, LumaViewApp};
use crate::components::button::{icon_button, icon_button_disabled, pill_button_disabled, svg_icon};
use crate::icons;
use crate::motion::MotionToken;
use crate::theme::{ThemePalette, with_alpha};

fn film_short_title(stock_id: &str, fallback: &str) -> String {
    match stock_id {
        "kodak-2383" => "柯达 2383",
        "cinestill-800t" => "CineStill 800T",
        "kodak-portra-400" => "柯达 Portra 400",
        "kodak-gold-200" => "柯达 Gold 200",
        "kodak-ektar-100" => "柯达 Ektar 100",
        "kodak-kodachrome-64" => "Kodachrome 64",
        "kodak-aerocolor-iv" => "柯达 Aerocolor",
        "fuji-classic-chrome" => "Classic Chrome",
        "fuji-classic-neg" => "Classic Neg",
        "fuji-pro-400h" => "富士 Pro 400H",
        "fuji-velvia-100" => "富士 Velvia 100",
        "fuji-eterna-500t" => "富士 Eterna 500T",
        "leica-m9-ccd" => "徕卡 M9 CCD",
        "leica-monochrom" => "徕卡 M9 黑白",
        "ricoh-gr-positive" => "理光 GR 正片",
        "ricoh-gr-negative" => "理光 GR 负片",
        "pentax-harubeni" => "宾得 春红",
        "kodak-trix-400" => "柯达 Tri-X 400",
        "fuji-acros-100" => "富士 Acros 100",
        "ricoh-gr-hibw" => "理光 GR 黑白",
        _ => fallback,
    }
    .to_string()
}

impl LumaViewApp {
    /// Translucent floating bottom-center canvas capsule for eyes-on-photo controls:
    /// `[对比原图 (\)] | [↩ 撤销] [↪ 重做] | [↺ 还原]`
    pub(crate) fn render_canvas_adjust_pill(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let params = self.adjustment.params();
        let is_identity = params.is_identity();
        let comparing = self.adjustment.is_comparing_original();
        let can_undo = self.adjustment.can_undo();
        let can_redo = self.adjustment.can_redo();
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };
        let hover_bg = palette.pill_hover;

        div()
            .id("canvas-adjust-floating-pill")
            .h(px(34.0))
            .px(px(6.0))
            .rounded_full()
            .bg(with_alpha(palette.surface_elevated, 0.94))
            .border_1()
            .border_color(palette.border)
            .shadow_md()
            .flex()
            .items_center()
            .gap(px(3.0))
            // Prevent clicks on the floating pill from leaking down into canvas panning
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            // 1. Compare Original (icon + clear Chinese label!)
            .child({
                let disabled = is_identity && !comparing;
                div()
                    .id("pill-btn-compare")
                    .h(px(24.0))
                    .px(px(9.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .bg(if comparing {
                        gpui::Hsla::from(palette.accent_soft)
                    } else {
                        gpui::Hsla::transparent_black()
                    })
                    .border_1()
                    .border_color(if comparing {
                        with_alpha(palette.accent, 0.55)
                    } else {
                        gpui::Hsla::transparent_black()
                    })
                    .when(!disabled, |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                    })
                    .when(disabled, |el| el.opacity(0.40))
                    .child(svg_icon(
                        icons::ICON_COMPARE,
                        13.0,
                        if comparing {
                            active_accent_text
                        } else {
                            palette.text_secondary
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(if comparing {
                                active_accent_text
                            } else {
                                palette.text_primary
                            })
                            .child(if comparing { "正在对比原图" } else { "对比原图" }),
                    )
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "切换对比原图", Some("\\"), cx);
                    }))
                    .when(!disabled, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_adjust_compare_original(cx);
                        }))
                    })
            })
            .child(div().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(palette.border_subtle))
            // 2. Undo / Redo
            .child(
                icon_button_disabled("pill-btn-undo", icons::ICON_UNDO, false, !can_undo, palette)
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "撤销上一步", Some("Ctrl+Z"), cx);
                    }))
                    .when(can_undo, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.undo_adjustment(cx)))
                    }),
            )
            .child(
                icon_button_disabled("pill-btn-redo", icons::ICON_REDO, false, !can_redo, palette)
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "重做", Some("Ctrl+Y"), cx);
                    }))
                    .when(can_redo, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| this.redo_adjustment(cx)))
                    }),
            )
            .child(div().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(palette.border_subtle))
            // 3. Reset All (undoable with Ctrl+Z!)
            .child({
                let disabled = is_identity;
                div()
                    .id("pill-btn-reset")
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(!disabled, |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                    })
                    .when(disabled, |el| el.opacity(0.40))
                    .child(svg_icon(icons::ICON_RESET, 12.5, palette.text_secondary))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child("还原"),
                    )
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(*hovered, "还原全部调色（可 Ctrl+Z 撤回）", None, cx);
                    }))
                    .when(!disabled, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.reset_adjustments_current(cx);
                        }))
                    })
            })
    }

    pub(crate) fn render_adjust_drawer(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.adjust_presence.progress();
        let outer_w = 336.0 * p;
        let slide_x = (1.0 - p) * MotionToken::Drawer.max_offset_px();

        let params = self.adjustment.params().clone();
        let is_identity = params.is_identity();
        let active_tab = self.adjustment.active_tab;
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };

        let has_master_active = self.adjustment.active_master_stock.is_some();
        let has_custom_film = !params.film_id.is_empty() && !has_master_active;
        let has_pro_edits = self.adjustment.section_has_edits(AdjustmentSection::Light)
            || self.adjustment.section_has_edits(AdjustmentSection::Color)
            || self.adjustment.section_has_edits(AdjustmentSection::AiSpatial)
            || self.adjustment.section_has_edits(AdjustmentSection::Detail)
            || self.adjustment.section_has_edits(AdjustmentSection::Curve)
            || self.adjustment.section_has_edits(AdjustmentSection::HslSplit);

        // 1. SINGLE-ROW 44px Header: `[AI 大师 | 滤镜库 | 精调]` + `[⚙]` + `[✕]`
        let tab_pill = |id: &'static str, label: &'static str, tab: AdjustDrawerTab, dot: bool| {
            let active = active_tab == tab;
            let hover_bg = palette.pill_hover;
            div()
                .id(id)
                .flex_1()
                .h(px(26.0))
                .rounded(px(5.5))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .bg(if active {
                    gpui::Hsla::from(palette.accent_soft)
                } else {
                    gpui::Hsla::transparent_black()
                })
                .border_1()
                .border_color(if active {
                    with_alpha(palette.accent, 0.50)
                } else {
                    gpui::Hsla::transparent_black()
                })
                .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                .text_size(px(11.5))
                .text_color(if active {
                    active_accent_text
                } else {
                    palette.text_secondary
                })
                .child(label)
                .when(dot, |el| {
                    el.child(div().size(px(4.5)).rounded_full().bg(palette.accent))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.adjustment.active_tab = tab;
                    this.adjustment.export_popover_open = false;
                    if matches!(tab, AdjustDrawerTab::Master | AdjustDrawerTab::Library) {
                        this.refresh_film_gallery_for_current_photo(cx);
                    }
                    cx.notify();
                }))
        };

        let header = div()
            .flex_shrink_0()
            .h(px(44.0))
            .px(px(10.0))
            .bg(palette.surface_elevated)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .p(px(2.0))
                    .rounded(px(7.0))
                    .bg(palette.canvas_bg)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(tab_pill(
                        "adj-tab-master",
                        "AI 大师",
                        AdjustDrawerTab::Master,
                        has_master_active,
                    ))
                    .child(tab_pill(
                        "adj-tab-library",
                        "滤镜库",
                        AdjustDrawerTab::Library,
                        has_custom_film,
                    ))
                    .child(tab_pill(
                        "adj-tab-pro",
                        "精调",
                        AdjustDrawerTab::Pro,
                        has_pro_edits,
                    )),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(1.0))
                    .child(
                        icon_button("btn-adjust-ai-settings", icons::ICON_SETTINGS, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(
                                    *hovered,
                                    "NPU / GPU 加速与云端 AI 设置",
                                    None,
                                    cx,
                                );
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjustment.export_popover_open = false;
                                this.open_settings_modal_tab(
                                    crate::ui_state::SettingsTab::SmartColor,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        icon_button("btn-x-adjust", icons::ICON_WIN_CLOSE, false, palette)
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "关闭调色面板", Some("A"), cx);
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_adjust_drawer(cx);
                            })),
                    ),
            );

        // 2. PINNED Non-Scrolling Active Filter Bar in `滤镜库` tab!
        //    User NEVER has to scroll past 20 cards to adjust Strength / Optics / AI Polish!
        let pinned_library_bar = if active_tab == AdjustDrawerTab::Library
            && (!params.film_id.is_empty() || params.has_film_optics())
        {
            Some(self.render_pinned_filter_controls(&params, false, palette, cx))
        } else {
            None
        };

        // 3. Scrollable Tab Body (distinct scroll ID per tab so scroll offsets never leak!)
        let scroll_id = match active_tab {
            AdjustDrawerTab::Master => "adjust-scroll-master",
            AdjustDrawerTab::Library => "adjust-scroll-library",
            AdjustDrawerTab::Pro => "adjust-scroll-pro",
        };
        let mut scroll_body = div()
            .id(scroll_id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(12.0))
            .pt(px(9.0))
            .pb(px(14.0))
            .flex()
            .flex_col()
            .gap(px(9.0));

        match active_tab {
            AdjustDrawerTab::Master => {
                scroll_body = scroll_body.child(self.render_master_tab_body(&params, palette, cx));
            }
            AdjustDrawerTab::Library => {
                scroll_body = scroll_body.child(self.render_library_tab_body(&params, palette, cx));
            }
            AdjustDrawerTab::Pro => {
                scroll_body = scroll_body.child(self.render_pro_tab_body(&params, palette, cx));
            }
        }

        // 4. Optional Upward Export Preference Drawer + Ultra-Clean 46px Single-Row Footer!
        let save_mode = self.config.adjustment_save_mode;
        let export_fmt = self.config.adjustment_export_format;
        let popover_open = self.adjustment.export_popover_open;

        let mode_short = match save_mode {
            AdjustmentSaveMode::AskEveryTime => "另存",
            AdjustmentSaveMode::Desktop => "桌面",
            AdjustmentSaveMode::Subfolder => "子目录",
        };
        let fmt_short = match export_fmt {
            AdjustmentExportFormat::Jpeg => "JPG",
            AdjustmentExportFormat::Png => "PNG",
            AdjustmentExportFormat::Tiff => "TIFF",
        };

        let seg_opt = |id: &'static str, label: &'static str, active: bool| {
            let hover_bg = palette.pill_hover;
            div()
                .id(id)
                .flex_1()
                .h(px(24.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(10.5))
                .bg(if active {
                    gpui::Hsla::from(palette.accent_soft)
                } else {
                    gpui::Hsla::from(palette.pill_bg)
                })
                .border_1()
                .border_color(if active {
                    with_alpha(palette.accent, 0.55)
                } else {
                    gpui::Hsla::from(palette.border_subtle)
                })
                .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                .text_color(if active {
                    active_accent_text
                } else {
                    palette.text_secondary
                })
                .child(label)
        };

        let export_popover = popover_open.then(|| {
            div()
                .flex_shrink_0()
                .px(px(12.0))
                .py(px(8.0))
                .bg(palette.surface_elevated)
                .border_t_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w(px(32.0))
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child("位置"),
                        )
                        .child(
                            seg_opt(
                                "adj-mode-ask",
                                "每次询问",
                                save_mode == AdjustmentSaveMode::AskEveryTime,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.adjustment_save_mode =
                                    AdjustmentSaveMode::AskEveryTime;
                                this.persist_config();
                                cx.notify();
                            })),
                        )
                        .child(
                            seg_opt(
                                "adj-mode-desktop",
                                "桌面",
                                save_mode == AdjustmentSaveMode::Desktop,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.adjustment_save_mode = AdjustmentSaveMode::Desktop;
                                this.persist_config();
                                cx.notify();
                            })),
                        )
                        .child(
                            seg_opt(
                                "adj-mode-subfolder",
                                "子目录",
                                save_mode == AdjustmentSaveMode::Subfolder,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.adjustment_save_mode = AdjustmentSaveMode::Subfolder;
                                this.persist_config();
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w(px(32.0))
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child("格式"),
                        )
                        .child(
                            seg_opt(
                                "adj-fmt-jpg",
                                "JPG",
                                export_fmt == AdjustmentExportFormat::Jpeg,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.adjustment_export_format =
                                    AdjustmentExportFormat::Jpeg;
                                this.persist_config();
                                cx.notify();
                            })),
                        )
                        .child(
                            seg_opt(
                                "adj-fmt-png",
                                "PNG",
                                export_fmt == AdjustmentExportFormat::Png,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.adjustment_export_format = AdjustmentExportFormat::Png;
                                this.persist_config();
                                cx.notify();
                            })),
                        )
                        .child(
                            seg_opt(
                                "adj-fmt-tiff",
                                "TIFF",
                                export_fmt == AdjustmentExportFormat::Tiff,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.adjustment_export_format =
                                    AdjustmentExportFormat::Tiff;
                                this.persist_config();
                                cx.notify();
                            })),
                        ),
                )
        });

        let hover_bg = palette.pill_hover;
        let footer = div()
            .flex_shrink_0()
            .h(px(46.0))
            .px(px(10.0))
            .bg(palette.surface)
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("btn-export-options-popover")
                    .flex_shrink_0()
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if popover_open {
                        gpui::Hsla::from(palette.accent_soft)
                    } else {
                        gpui::Hsla::from(palette.pill_bg)
                    })
                    .border_1()
                    .border_color(if popover_open {
                        with_alpha(palette.accent, 0.55)
                    } else {
                        gpui::Hsla::from(palette.border_subtle)
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .text_size(px(11.0))
                    .text_color(if popover_open {
                        active_accent_text
                    } else {
                        palette.text_secondary
                    })
                    .child(format!("{mode_short} · {fmt_short}"))
                    .child(svg_icon(
                        if popover_open {
                            icons::ICON_CHEVRON_DOWN
                        } else {
                            icons::ICON_CHEVRON_UP
                        },
                        11.0,
                        if popover_open {
                            active_accent_text
                        } else {
                            palette.text_muted
                        },
                    ))
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        this.set_hover_tooltip(
                            *hovered && !this.adjustment.export_popover_open,
                            "切换导出位置与图片格式",
                            None,
                            cx,
                        );
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.adjustment.export_popover_open = !this.adjustment.export_popover_open;
                        if this.adjustment.export_popover_open {
                            this.active_tooltip = None;
                        }
                        cx.notify();
                    })),
            )
            .child({
                let exporting_n = self.export_limiter.active_count();
                let save_label = if exporting_n > 1 {
                    format!("导出中 ({exporting_n})…")
                } else if exporting_n == 1 {
                    "导出中…".to_owned()
                } else {
                    "保存副本".to_owned()
                };
                div().flex_1().child(
                    pill_button_disabled(
                        "btn-adjust-save",
                        save_label,
                        Some(icons::ICON_SAVE),
                        None,
                        !is_identity || exporting_n > 0,
                        exporting_n > 0,
                        palette,
                    )
                    .w_full()
                    .h(px(30.0))
                    .justify_center()
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tooltip(
                            *hovered,
                            "无损导出全分辨率副本（永不覆盖原图）",
                            Some("Ctrl+S"),
                            cx,
                        );
                    }))
                    .when(exporting_n == 0, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.adjustment.export_popover_open = false;
                            this.save_visible_dialog(cx);
                        }))
                    }),
                )
            });

        let card = div()
            .w(px(320.0))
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
            .when_some(pinned_library_bar, |el, bar| el.child(bar))
            .child(scroll_body)
            .when_some(export_popover, |el, pop| el.child(pop))
            .child(footer);

        div()
            .id("adjust-drawer")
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

    /// Reusable compact active-filter strength & collapsible optics control block:
    /// - Used in-place right under the 3 cards in `AI 大师` tab
    /// - Used PINNED above the grid in `滤镜库` tab (never scrolls out of reach!)
    fn render_pinned_filter_controls(
        &self,
        params: &lumaview_adjust::AdjustmentParams,
        is_master_tab: bool,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };
        let active_film_id = params.film_id.as_str();
        let is_mono = find_builtin_film(active_film_id).is_some_and(|m| m.is_monochrome);
        let film_enabled = params.enabled_film;
        let optics_open = self.adjustment.optics_expanded;
        let active_name = film_short_title(active_film_id, &film_display_name(active_film_id));
        let readapt_id = active_film_id.to_string();
        let hover_bg = palette.pill_hover;

        let mut box_el = if is_master_tab {
            div()
                .p(px(9.0))
                .rounded(px(8.0))
                .bg(palette.surface_elevated)
                .border_1()
                .border_color(palette.border_subtle)
                .flex()
                .flex_col()
                .gap(px(6.0))
        } else {
            div()
                .flex_shrink_0()
                .px(px(12.0))
                .py(px(8.0))
                .bg(palette.surface_elevated)
                .border_b_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .gap(px(5.0))
        };

        box_el = box_el
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(palette.text_primary)
                            .child(active_name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .when(!is_master_tab && !readapt_id.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("btn-film-readapt")
                                        .px(px(6.5))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .bg(palette.accent_soft)
                                        .border_1()
                                        .border_color(with_alpha(palette.accent, 0.45))
                                        .hover(move |s| s.bg(hover_bg))
                                        .text_size(px(10.0))
                                        .text_color(active_accent_text)
                                        .child("✦ 叠加自然精修")
                                        .on_hover(cx.listener(|this, hovered, _, cx| {
                                            this.set_hover_tooltip(
                                                *hovered,
                                                "保留当前滤镜与强度/质感，叠加自然精修并两者同时保存",
                                                None,
                                                cx,
                                            );
                                        }))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.run_film_plus_natural_retouch(cx);
                                        })),
                                )
                            })
                            .when(is_master_tab, |el| {
                                el.child(
                                    div()
                                        .id("btn-jump-pro-from-master")
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .bg(palette.pill_bg)
                                        .hover(move |s| s.bg(hover_bg))
                                        .text_size(px(10.0))
                                        .text_color(active_accent_text)
                                        .child("去精调 →")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.adjustment.active_tab = AdjustDrawerTab::Pro;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .id("btn-toggle-optics-drawer")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(if optics_open {
                                        gpui::Hsla::from(palette.accent_soft)
                                    } else {
                                        gpui::Hsla::from(palette.pill_bg)
                                    })
                                    .when(!optics_open, |el| el.hover(move |s| s.bg(hover_bg)))
                                    .text_size(px(10.0))
                                    .text_color(if optics_open {
                                        active_accent_text
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(if optics_open { "质感 ▴" } else { "质感 ▾" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.adjustment.optics_expanded =
                                            !this.adjustment.optics_expanded;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("btn-film-toggle-eye")
                                    .size(px(20.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                                        this.set_hover_tooltip(
                                            *hovered,
                                            if film_enabled {
                                                "暂时隐藏胶片滤镜效果"
                                            } else {
                                                "恢复显示胶片滤镜效果"
                                            },
                                            None,
                                            cx,
                                        );
                                    }))
                                    .child(svg_icon(
                                        if film_enabled {
                                            icons::ICON_EYE
                                        } else {
                                            icons::ICON_EYE_OFF
                                        },
                                        12.5,
                                        if film_enabled {
                                            palette.text_secondary
                                        } else {
                                            palette.text_muted
                                        },
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.adjustment.toggle_film_enabled();
                                        this.schedule_live_adjustment_preview(false, cx);
                                        this.schedule_debounced_full_res();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Strength slider ALWAYS immediately visible without scrolling!
            .child(self.render_adjust_slider_row(FILM_OPTICS_SLIDERS[0], params, palette, cx));

        if optics_open {
            for spec in &FILM_OPTICS_SLIDERS[1..] {
                if is_mono && spec.action == AdjustmentAction::SetFilmSkinProtect {
                    continue;
                }
                if !is_master_tab && spec.action == AdjustmentAction::SetFilmAiAdapt {
                    continue;
                }
                box_el = box_el.child(self.render_adjust_slider_row(*spec, params, palette, cx));
            }
        }

        box_el
    }

    /// Tab 1: `AI 大师` — One-Click NPU/GPU Full-Tool AI Retouch Agent
    fn render_master_tab_body(
        &self,
        params: &lumaview_adjust::AdjustmentParams,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };
        let active_film_id = params.film_id.as_str();
        let active_master_id = self.adjustment.active_master_stock.as_deref();
        let ai_busy = self.adjustment.ai_in_flight;
        let thumb_map = self
            .film_thumbnails
            .as_ref()
            .filter(|(g, p, _)| {
                *g == self.state.generation && self.state.current_path() == Some(p.as_path())
            })
            .map(|(_, _, m)| m);
        let master_thumb_map = self
            .master_film_thumbnails
            .as_ref()
            .filter(|(g, p, _)| {
                *g == self.state.generation && self.state.current_path() == Some(p.as_path())
            })
            .map(|(_, _, m)| m);
        let masks_opt = self
            .film_semantic_masks
            .as_ref()
            .filter(|(g, p, _)| {
                *g == self.state.generation && self.state.current_path() == Some(p.as_path())
            })
            .map(|(_, _, m)| m);

        let mut container = div().flex().flex_col().gap(px(9.0));

        // 1. Quiet 1-line engine telemetry (shows active NPU/GPU + NPU Pro capabilities cleanly)
        if let Some(masks) = masks_opt
            && masks.stats.used_neural_models
        {
            let dev_short = if masks.stats.engine_label.contains("NPU") {
                "Intel NPU"
            } else if masks.stats.engine_label.contains("DirectML")
                || masks.stats.engine_label.contains("GPU")
            {
                "DirectML GPU"
            } else {
                masks.stats.engine_label.as_str()
            };
            let pro_tag = if masks.stats.has_depth_model && masks.stats.has_nima_judge {
                "Pro 3D·审美"
            } else if masks.stats.has_depth_model {
                "Pro 3D景深"
            } else {
                "全工具精算"
            };
            container = container.child(
                div()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(palette.text_muted)
                            .child(format!(
                                "{} · {}ms · {}",
                                dev_short,
                                masks.stats.inference_ms,
                                masks.stats.theme.label_zh(),
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .text_color(if masks.stats.has_depth_model {
                                active_accent_text
                            } else {
                                palette.text_muted
                            })
                            .child(pro_tag),
                    ),
            );
        } else if self.model_download_in_flight {
            container = container.child(
                div()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(palette.surface_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .text_size(px(10.5))
                    .text_color(active_accent_text)
                    .truncate()
                    .child(
                        self.model_download_status
                            .clone()
                            .unwrap_or_else(|| "正在下载本地 AI 语义模型包…".to_string()),
                    ),
            );
        } else if !self.model_pack_status.is_complete() {
            let hover_bg = palette.pill_hover;
            container = container.child(
                div()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(palette.surface_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(palette.text_secondary)
                            .child(if self.npu_probe.npu_ready || self.npu_probe.dml_gpu_ready {
                                "下载 NPU/GPU 模型启用全工具 AI (~27MB)"
                            } else {
                                "下载本地语义 AI 模型 (~27MB)"
                            }),
                    )
                    .child(
                        div()
                            .id("btn-film-dl-npu")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(palette.accent_soft)
                            .border_1()
                            .border_color(with_alpha(palette.accent, 0.45))
                            .hover(move |s| s.bg(hover_bg))
                            .text_size(px(10.0))
                            .text_color(active_accent_text)
                            .child("一键下载")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.download_local_ai_models(cx);
                            })),
                    ),
            );
        } else {
            container = container.child(
                div()
                    .px(px(2.0))
                    .text_size(px(10.5))
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(if self.film_analysis_in_flight {
                        "AI 正在识别画面并调动全套工具精算 3 套方案…"
                    } else {
                        "点击任意 AI 大师方案，一键联动全套调色工具出片"
                    }),
            );
        }

        // 2. Top-3 「AI 大师滤镜」 Hero Cards (live finished thumbnails + tool badges!)
        let mut cards_col = div().flex().flex_col().gap(px(6.0));
        for (idx, preset) in self.master_film_presets.iter().enumerate() {
            if let Some(meta) = find_builtin_film(preset.stock_id) {
                let selected = active_master_id == Some(meta.id) && active_film_id == meta.id;
                let hover_bg = palette.pill_hover;
                let title = film_short_title(meta.id, meta.name_zh);
                let preview_img = master_thumb_map
                    .and_then(|m| m.get(meta.id))
                    .or_else(|| thumb_map.and_then(|m| m.get(meta.id)))
                    .cloned();

                let thumb_el = if let Some(ri) = preview_img {
                    div()
                        .w(px(68.0))
                        .h(px(46.0))
                        .flex_shrink_0()
                        .rounded(px(5.0))
                        .overflow_hidden()
                        .border_1()
                        .border_color(if selected {
                            with_alpha(palette.accent, 0.75)
                        } else {
                            gpui::Hsla::from(palette.border_subtle)
                        })
                        .bg(palette.canvas_bg)
                        .child(img(ri).size_full().object_fit(ObjectFit::Cover))
                } else {
                    div()
                        .w(px(68.0))
                        .h(px(46.0))
                        .flex_shrink_0()
                        .rounded(px(5.0))
                        .overflow_hidden()
                        .flex()
                        .children(meta.swatch_colors.into_iter().map(|hex| {
                            div().flex_1().h_full().bg(rgb(hex))
                        }))
                };

                let tools_count = preset.used_tools.len();
                let card_right_badge = match (preset.nima_score, tools_count > 0) {
                    (Some(sc), true) => format!("审美{sc:.1} · {tools_count}项"),
                    (Some(sc), false) => format!("审美 {sc:.1}"),
                    (None, true) => format!("{tools_count}项工具"),
                    (None, false) => String::new(),
                };

                cards_col = cards_col.child(
                    div()
                        .id(("film-rec-row", idx))
                        .p(px(6.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .bg(if selected {
                            gpui::Hsla::from(palette.accent_soft)
                        } else {
                            gpui::Hsla::from(palette.surface_elevated)
                        })
                        .border_1()
                        .border_color(if selected {
                            with_alpha(palette.accent, 0.65)
                        } else {
                            gpui::Hsla::from(palette.border_subtle)
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .child(thumb_el)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.5))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(if selected {
                                                    active_accent_text
                                                } else {
                                                    palette.text_primary
                                                })
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(5.5))
                                                .py(px(1.5))
                                                .rounded(px(4.0))
                                                .bg(if selected {
                                                    with_alpha(palette.accent, 0.22)
                                                } else {
                                                    gpui::Hsla::from(palette.pill_bg)
                                                })
                                                .text_size(px(9.5))
                                                .text_color(if selected {
                                                    active_accent_text
                                                } else {
                                                    palette.text_secondary
                                                })
                                                .child(preset.master_badge),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(10.0))
                                                .text_color(palette.text_muted)
                                                .child(
                                                    preset
                                                        .tune_tags
                                                        .split(" · ")
                                                        .take(2)
                                                        .collect::<Vec<_>>()
                                                        .join(" · "),
                                                ),
                                        )
                                        .when(!card_right_badge.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(9.5))
                                                    .text_color(if selected {
                                                        active_accent_text
                                                    } else {
                                                        palette.text_muted
                                                    })
                                                    .child(card_right_badge),
                                            )
                                        }),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.apply_master_film_preset(idx, cx);
                        })),
                );
            }
        }
        container = container.child(cards_col);

        // 3. In-place Active Master Filter Intensity + Optics Quick Controls (ZERO scrolling!)
        if !active_film_id.is_empty() || params.has_film_optics() {
            container =
                container.child(self.render_pinned_filter_controls(params, true, palette, cx));
        }

        // 3.5 Plan-A Smart High-ISO Noise Suggestion (appears ONLY on noisy/night shots when DRUNet isn't on yet!)
        let high_noise_detected = masks_opt.is_some_and(|m| m.stats.source_noise_level > 0.34);
        if (high_noise_detected || self.denoise_in_flight.is_some()) && params.ai_denoise < 1.0
            || self.denoise_in_flight.is_some()
        {
            let hover_bg = palette.pill_hover;
            let denoise_busy = self.denoise_in_flight.is_some();
            container = container.child(
                div()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .bg(palette.surface_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(if denoise_busy {
                                active_accent_text
                            } else {
                                palette.text_secondary
                            })
                            .child(
                                self.denoise_status
                                    .clone()
                                    .unwrap_or_else(|| "检测到暗部/高感噪点".to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id("btn-master-smart-denoise")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(palette.accent_soft)
                            .border_1()
                            .border_color(with_alpha(palette.accent, 0.45))
                            .hover(move |s| s.bg(hover_bg))
                            .text_size(px(10.0))
                            .text_color(active_accent_text)
                            .child(if denoise_busy { "取消" } else { "✦ NPU 降噪" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if denoise_busy {
                                    this.cancel_preview_denoise();
                                    cx.notify();
                                } else {
                                    this.adjustment.dispatch(AdjustmentAction::SetAiDenoise, 38.0);
                                    this.trigger_preview_drunet_denoise(cx);
                                }
                            })),
                    ),
            );
        }

        // 4. Dual Natural Retouch Paths (Standalone OR Preserving Active Filter) + Cloud Prompt
        let hover_bg = palette.pill_hover;
        let cloud_open = self.adjustment.cloud_prompt_expanded;
        let has_active_filter = !active_film_id.is_empty() && params.enabled_film;
        let mut extra_ai = div()
            .pt(px(8.0))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .id("btn-natural-ai-retouch")
                            .flex_1()
                            .h(px(28.0))
                            .px(px(6.0))
                            .rounded(px(6.0))
                            .bg(palette.pill_bg)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .when(ai_busy, |el| el.opacity(0.55).cursor_default())
                            .when(!ai_busy, |el| el.cursor_pointer().hover(move |s| s.bg(hover_bg)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(3.5))
                            .text_size(px(10.5))
                            .text_color(palette.text_primary)
                            .child(svg_icon(icons::ICON_SPARKLES, 11.5, active_accent_text))
                            .child(if ai_busy {
                                "精修中…"
                            } else if has_active_filter {
                                "单独精修"
                            } else {
                                "单独自然精修"
                            })
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(
                                    *hovered,
                                    "路径 1：仅做无滤镜自然精修（不保留滤镜）",
                                    None,
                                    cx,
                                );
                            }))
                            .when(!ai_busy, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| {
                                    this.run_natural_ai_retouch(cx);
                                }))
                            }),
                    )
                    .when(has_active_filter, |el| {
                        let accent_hover = with_alpha(palette.accent, if palette.is_dark { 0.34 } else { 0.22 });
                        el.child(
                            div()
                                .id("btn-film-plus-natural-retouch")
                                .flex_1()
                                .h(px(28.0))
                                .px(px(6.0))
                                .rounded(px(6.0))
                                .bg(palette.accent_soft)
                                .border_1()
                                .border_color(with_alpha(palette.accent, 0.50))
                                .when(ai_busy, |el| el.opacity(0.55).cursor_default())
                                .when(!ai_busy, |el| {
                                    el.cursor_pointer().hover(move |s| s.bg(accent_hover))
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(3.5))
                                .text_size(px(10.5))
                                .text_color(active_accent_text)
                                .child(svg_icon(icons::ICON_SPARKLES, 11.5, active_accent_text))
                                .child(if ai_busy { "精修中…" } else { "滤镜+精修" })
                                .on_hover(cx.listener(|this, hovered, _, cx| {
                                    this.set_hover_tooltip(
                                        *hovered,
                                        "路径 2：保留当前滤镜及强度/质感，叠加自然精修并两者同时保存",
                                        None,
                                        cx,
                                    );
                                }))
                                .when(!ai_busy, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.run_film_plus_natural_retouch(cx);
                                    }))
                                }),
                        )
                    })
                    .child(
                        div()
                            .id("btn-toggle-cloud-prompt")
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if cloud_open {
                                gpui::Hsla::from(palette.accent_soft)
                            } else {
                                gpui::Hsla::from(palette.pill_bg)
                            })
                            .border_1()
                            .border_color(if cloud_open {
                                with_alpha(palette.accent, 0.55)
                            } else {
                                gpui::Hsla::from(palette.border_subtle)
                            })
                            .hover(move |s| s.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .text_color(if cloud_open {
                                active_accent_text
                            } else {
                                palette.text_secondary
                            })
                            .child(if has_active_filter {
                                if cloud_open { "云端▴" } else { "云端▾" }
                            } else if cloud_open {
                                "云端指令 ▴"
                            } else {
                                "云端指令 ▾"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjustment.cloud_prompt_expanded =
                                    !this.adjustment.cloud_prompt_expanded;
                                cx.notify();
                            })),
                    ),
            );

        if cloud_open {
            let active_idx = self.adjustment.ai_style_preset_idx;
            let focus_handle = self.focus_handle.clone();
            let view_entity = cx.entity();
            let prompt_focused = self.active_text_input == ActiveTextInput::AdjustAiPrompt;
            let (pb, ps, pa) = self.adjust_prompt_buf.visual_segments();
            let prompt_empty = self.adjust_prompt_buf.text().is_empty();
            let pb_s = pb.to_owned();
            let ps_s = ps.to_owned();
            let pa_s = pa.to_owned();
            let has_ps = !ps_s.is_empty();

            extra_ai = extra_ai.child(
                div()
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.surface_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .children(AI_STYLE_PRESETS.iter().enumerate().map(|(idx, (name, _))| {
                                let sel = idx == active_idx;
                                div()
                                    .id(("ai-preset", idx))
                                    .flex_1()
                                    .h(px(22.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(10.0))
                                    .bg(if sel {
                                        gpui::Hsla::from(palette.accent_soft)
                                    } else {
                                        gpui::Hsla::from(palette.pill_bg)
                                    })
                                    .border_1()
                                    .border_color(if sel {
                                        palette.accent
                                    } else {
                                        palette.border_subtle
                                    })
                                    .text_color(if sel {
                                        active_accent_text
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(*name)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.adjustment.ai_style_preset_idx = idx;
                                        cx.notify();
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .id("adjust-ai-prompt-input")
                            .relative()
                            .w_full()
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .overflow_hidden()
                            .bg(palette.canvas_bg)
                            .border_1()
                            .border_color(if prompt_focused {
                                palette.accent
                            } else {
                                palette.border_subtle
                            })
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .cursor_text()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    this.active_text_input = ActiveTextInput::AdjustAiPrompt;
                                    if ev.click_count >= 2 {
                                        this.adjust_prompt_buf.select_all();
                                    } else {
                                        this.adjust_prompt_buf.clear_selection();
                                        this.adjust_prompt_buf.move_end();
                                    }
                                    cx.notify();
                                }),
                            )
                            .when(prompt_focused, |el| {
                                el.child(
                                    canvas(
                                        |_, _, _| {},
                                        move |bounds, _, window, cx| {
                                            window.handle_input(
                                                &focus_handle,
                                                ElementInputHandler::new(bounds, view_entity),
                                                cx,
                                            );
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                            })
                            .child(if prompt_empty && !prompt_focused {
                                div()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child("输入修图要求：如 王家卫港风、压暗天空…")
                            } else {
                                div()
                                    .flex()
                                    .items_center()
                                    .whitespace_nowrap()
                                    .text_color(palette.text_primary)
                                    .when(!pb_s.is_empty(), |e| e.child(pb_s))
                                    .when(has_ps, |e| {
                                        e.child(
                                            div()
                                                .px(px(1.5))
                                                .rounded(px(2.0))
                                                .bg(palette.accent)
                                                .text_color(rgb(0xFFFFFF))
                                                .child(ps_s),
                                        )
                                    })
                                    .when(prompt_focused && !has_ps, |e| {
                                        e.child(div().w(px(1.5)).h(px(13.0)).bg(palette.accent))
                                    })
                                    .when(!pa_s.is_empty(), |e| e.child(pa_s))
                            }),
                    )
                    .child(
                        pill_button_disabled(
                            "btn-send-cloud-ai",
                            if ai_busy {
                                "云端视觉模型分析中…"
                            } else {
                                "发送给云端视觉大模型修图"
                            },
                            Some(icons::ICON_SPARKLES),
                            None,
                            true,
                            ai_busy,
                            palette,
                        )
                        .w_full()
                        .justify_center()
                        .when(!ai_busy, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.run_cloud_ai_retouch(cx);
                            }))
                        }),
                    ),
            );
        }
        container = container.child(extra_ai);

        container
    }

    /// Tab 2: `滤镜库` — Pure self-customization 20-stock Film + External `.cube`/HaldCLUT browser
    /// (Active filter Strength / Optics / AI Polish bar is PINNED above this scroll area!)
    fn render_library_tab_body(
        &self,
        params: &lumaview_adjust::AdjustmentParams,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };
        let active_film_id = params.film_id.as_str();
        let active_master_id = self.adjustment.active_master_stock.as_deref();
        let cat = self.adjustment.film_category;
        let thumb_map = self
            .film_thumbnails
            .as_ref()
            .filter(|(g, p, _)| {
                *g == self.state.generation && self.state.current_path() == Some(p.as_path())
            })
            .map(|(_, _, m)| m);

        let mut container = div().flex().flex_col().gap(px(8.0));

        // 1. Brand Filter Chips
        let cats: &[(FilmFilterCategory, &str)] = &[
            (FilmFilterCategory::All, "全部"),
            (FilmFilterCategory::Kodak, "柯达"),
            (FilmFilterCategory::Fujifilm, "富士"),
            (FilmFilterCategory::Leica, "徕卡"),
            (FilmFilterCategory::RicohPentax, "理光·宾得"),
            (FilmFilterCategory::Monochrome, "黑白"),
            (FilmFilterCategory::Custom, "外部 LUT"),
        ];
        container = container.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.0))
                .children(cats.iter().enumerate().map(|(idx, (c, label))| {
                    let active = cat == *c;
                    let target = *c;
                    let hover_bg = palette.pill_hover;
                    div()
                        .id(("film-cat", idx))
                        .px(px(7.0))
                        .py(px(2.5))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .bg(if active {
                            gpui::Hsla::from(palette.accent_soft)
                        } else {
                            gpui::Hsla::from(palette.pill_bg)
                        })
                        .border_1()
                        .border_color(if active {
                            with_alpha(palette.accent, 0.55)
                        } else {
                            gpui::Hsla::from(palette.border_subtle)
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .text_size(px(10.5))
                        .text_color(if active {
                            active_accent_text
                        } else {
                            palette.text_secondary
                        })
                        .child(*label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.adjustment.film_category = target;
                            cx.notify();
                        }))
                })),
        );

        // 2. Clean 2-Column Live Thumbnail Grid
        struct CardItem {
            id: String,
            thumb_key: String,
            title: String,
            swatches: [u32; 3],
            clear_film: bool,
        }

        let mut cards: Vec<CardItem> = Vec::new();
        if cat != FilmFilterCategory::Custom {
            cards.push(CardItem {
                id: String::new(),
                thumb_key: "__original__".to_string(),
                title: "原片直出".to_string(),
                swatches: [0x555555, 0x888888, 0xBBBBBB],
                clear_film: true,
            });
            for stock in BUILTIN_FILM_STOCKS {
                let keep = match cat {
                    FilmFilterCategory::All => true,
                    FilmFilterCategory::Kodak => stock.brand == FilmBrand::Kodak,
                    FilmFilterCategory::Fujifilm => stock.brand == FilmBrand::Fujifilm,
                    FilmFilterCategory::Leica => stock.brand == FilmBrand::Leica,
                    FilmFilterCategory::RicohPentax => stock.brand == FilmBrand::RicohPentax,
                    FilmFilterCategory::Monochrome => stock.is_monochrome,
                    FilmFilterCategory::Custom => false,
                };
                if keep {
                    cards.push(CardItem {
                        id: stock.id.to_string(),
                        thumb_key: stock.id.to_string(),
                        title: film_short_title(stock.id, stock.name_zh),
                        swatches: stock.swatch_colors,
                        clear_film: false,
                    });
                }
            }
        }
        if cat == FilmFilterCategory::All || cat == FilmFilterCategory::Custom {
            for custom in &self.custom_luts {
                cards.push(CardItem {
                    id: custom.id.clone(),
                    thumb_key: custom.id.clone(),
                    title: custom.display_name.clone(),
                    swatches: [0x4B6B8A, 0x8B7BA8, 0xD2A878],
                    clear_film: false,
                });
            }
        }

        let mut grid = div().flex().flex_col().gap(px(6.0));
        if cards.is_empty() {
            grid = grid.child(
                div()
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .bg(palette.surface_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .text_size(px(11.0))
                    .text_color(palette.text_muted)
                    .child("暂无外部 LUT，点击下方导入 .cube 或 RawTherapee HaldCLUT .png 即可使用。"),
            );
        } else {
            for (row_idx, pair) in cards.chunks(2).enumerate() {
                let mut row = div().flex().gap(px(6.0));
                for (col_idx, item) in pair.iter().enumerate() {
                    let selected = if item.clear_film {
                        active_film_id.is_empty()
                    } else {
                        active_film_id == item.id && active_master_id.is_none()
                    };
                    let target_id = item.id.clone();
                    let preview_img = thumb_map.and_then(|m| m.get(&item.thumb_key)).cloned();
                    let hover_border = with_alpha(palette.accent, 0.7);

                    let preview_box = if let Some(ri) = preview_img {
                        div()
                            .w_full()
                            .h(px(64.0))
                            .overflow_hidden()
                            .bg(palette.canvas_bg)
                            .child(img(ri).size_full().object_fit(ObjectFit::Cover))
                    } else {
                        div()
                            .w_full()
                            .h(px(64.0))
                            .flex()
                            .children(item.swatches.into_iter().map(|hex| {
                                div().flex_1().h_full().bg(rgb(hex))
                            }))
                    };

                    row = row.child(
                        div()
                            .id(("film-card", row_idx * 2 + col_idx))
                            .flex_1()
                            .min_w_0()
                            .rounded(px(7.0))
                            .overflow_hidden()
                            .cursor_pointer()
                            .bg(palette.surface_elevated)
                            .border_1()
                            .border_color(if selected {
                                palette.accent
                            } else {
                                palette.border_subtle
                            })
                            .hover(move |s| s.border_color(hover_border))
                            .flex()
                            .flex_col()
                            .child(preview_box)
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(4.5))
                                    .bg(if selected {
                                        gpui::Hsla::from(palette.accent_soft)
                                    } else {
                                        gpui::Hsla::from(palette.surface_elevated)
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .text_color(if selected {
                                                active_accent_text
                                            } else {
                                                palette.text_primary
                                            })
                                            .child(item.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .gap(px(2.0))
                                            .children(item.swatches.into_iter().map(|hex| {
                                                div().size(px(4.5)).rounded_full().bg(rgb(hex))
                                            })),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_film_stock(target_id.clone(), false, cx);
                            })),
                    );
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1());
                }
                grid = grid.child(row);
            }
        }
        container = container.child(grid);

        // 3. External `.cube` / HaldCLUT Import Bar
        let hover_bg = palette.pill_hover;
        container = container.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("btn-import-custom-lut")
                        .flex_1()
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(palette.pill_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .hover(move |s| s.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.5))
                        .text_color(palette.text_primary)
                        .child("+ 导入 .cube / HaldCLUT")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.import_custom_lut_dialog(cx);
                        })),
                )
                .child(
                    div()
                        .id("btn-open-lut-folder")
                        .h(px(28.0))
                        .px(px(9.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(palette.pill_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .hover(move |s| s.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.5))
                        .text_color(palette.text_secondary)
                        .child("目录")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_custom_luts_folder(cx);
                        })),
                ),
        );

        container
    }

    /// Tab 3: `精调` — Photographer-first 5 clean sections (ONLY `光影` expanded by default so all
    /// 6 core light sliders + live RGB histogram fit comfortably on 1 screen with zero scrolling!)
    fn render_pro_tab_body(
        &self,
        params: &lumaview_adjust::AdjustmentParams,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };
        let live_hist = self
            .live_histogram
            .as_deref()
            .or_else(|| self.current_metadata.as_ref().map(|m| &m.histogram));

        let mut col = div().flex().flex_col().gap(px(5.0));

        // 1. Live RGB + Luma Histogram
        if let Some(hist) = live_hist {
            col = col.child(render_compact_histogram(hist, palette));
        }

        // 2. Concise AI tool-invocation badge (only when AI applied edits)
        if let Some(summary) = &self.adjustment.ai_summary {
            col = col.child(
                div()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(palette.surface_elevated)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .text_size(px(10.5))
                    .text_color(active_accent_text)
                    .truncate()
                    .child(summary.clone()),
            );
        }

        // 3. Section 1: 光影 (Default OPEN — 曝光 / 对比度 / 高光 / 阴影 / 白色色阶 / 黑色色阶)
        let light_open = self.adjustment.sec_light_open;
        let mut light_sec = div().flex().flex_col().gap(px(3.5)).child(
            self.render_accordion_header(
                "sec-hdr-light",
                "光影",
                AdjustmentSection::Light,
                light_open,
                palette,
                cx,
            ),
        );
        if light_open {
            for spec in LIGHT_SLIDERS {
                light_sec =
                    light_sec.child(self.render_adjust_slider_row(*spec, params, palette, cx));
            }
        }
        col = col.child(light_sec);

        // 4. Section 2: 色彩与白平衡 (Default collapsed — 灰点吸管 + 色温 / 色调 / 自然饱和度 / 饱和度)
        let color_open = self.adjustment.sec_color_open;
        let mut color_sec = div()
            .pt(px(3.5))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.render_accordion_header(
                "sec-hdr-color",
                "色彩与白平衡",
                AdjustmentSection::Color,
                color_open,
                palette,
                cx,
            ));
        if color_open {
            let eyedrop_on = self.adjustment.wb_eyedropper_active;
            color_sec = color_sec.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb(px(2.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(palette.text_muted)
                            .child("白平衡校准"),
                    )
                    .child(
                        div()
                            .id("btn-wb-eyedropper")
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .bg(if eyedrop_on {
                                gpui::Hsla::from(palette.accent_soft)
                            } else {
                                gpui::Hsla::from(palette.pill_bg)
                            })
                            .border_1()
                            .border_color(if eyedrop_on {
                                palette.accent
                            } else {
                                palette.border_subtle
                            })
                            .text_size(px(10.5))
                            .text_color(if eyedrop_on {
                                active_accent_text
                            } else {
                                palette.text_secondary
                            })
                            .child(svg_icon(
                                icons::ICON_EYEDROPPER,
                                12.0,
                                if eyedrop_on {
                                    palette.accent
                                } else {
                                    palette.text_secondary
                                },
                            ))
                            .child(if eyedrop_on { "点击画面灰点…" } else { "灰点吸管" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjustment.wb_eyedropper_active =
                                    !this.adjustment.wb_eyedropper_active;
                                cx.notify();
                            })),
                    ),
            );
            for spec in COLOR_SLIDERS {
                color_sec =
                    color_sec.child(self.render_adjust_slider_row(*spec, params, palette, cx));
            }
        }
        col = col.child(color_sec);

        // 4.5 Section: AI 空间与降噪 (Default collapsed — 3D 立体打光 / 光学景深虚化 / AI 暗光重构 / NPU AI 降噪)
        let ai_spatial_open = self.adjustment.sec_ai_spatial_open;
        let mut spatial_sec = div()
            .pt(px(3.5))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.render_accordion_header(
                "sec-hdr-ai-spatial",
                "AI 空间与降噪",
                AdjustmentSection::AiSpatial,
                ai_spatial_open,
                palette,
                cx,
            ));
        if ai_spatial_open {
            let hover_bg = palette.pill_hover;
            if !self.model_pack_status.has_any_pro() {
                spatial_sec = spatial_sec.child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(palette.surface_elevated)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.0))
                                .text_color(palette.text_secondary)
                                .child("需下载 NPU Pro 专业包 (~199MB)"),
                        )
                        .child(
                            div()
                                .id("btn-spatial-dl-pro")
                                .flex_shrink_0()
                                .px(px(7.0))
                                .py(px(2.5))
                                .rounded(px(5.0))
                                .bg(palette.accent_soft)
                                .border_1()
                                .border_color(with_alpha(palette.accent, 0.45))
                                .when(self.pro_model_download_in_flight, |el| {
                                    el.opacity(0.55).cursor_default()
                                })
                                .when(!self.pro_model_download_in_flight, |el| {
                                    el.cursor_pointer().hover(move |s| s.bg(hover_bg))
                                })
                                .text_size(px(10.0))
                                .text_color(active_accent_text)
                                .child(if self.pro_model_download_in_flight {
                                    "下载中…"
                                } else {
                                    "一键下载"
                                })
                                .when(!self.pro_model_download_in_flight, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.download_pro_ai_models(cx);
                                    }))
                                }),
                        ),
                );
            }

            // 1. 3D 立体打光 + 2. 光学景深虚化
            spatial_sec = spatial_sec
                .child(self.render_adjust_slider_row(AI_SPATIAL_SLIDERS[0], params, palette, cx))
                .child(self.render_adjust_slider_row(AI_SPATIAL_SLIDERS[1], params, palette, cx));

            // Focus plane selector pills (cleanly shown for Depth Blur / Relight!)
            let cur_focus = params.depth_focus;
            let focus_opts: [(&str, f32, bool); 4] = [
                ("自动主体", -1.0, cur_focus < 0.0),
                ("前景", 0.85, (cur_focus - 0.85).abs() < 0.14),
                ("中景", 0.50, (cur_focus - 0.50).abs() < 0.16),
                ("远景", 0.15, (0.0..0.34).contains(&cur_focus)),
            ];
            spatial_sec = spatial_sec.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(palette.text_muted)
                            .child("焦点"),
                    )
                    .children(focus_opts.into_iter().enumerate().map(|(i, (lbl, val, sel))| {
                        div()
                            .id(("btn-depth-focus", i))
                            .flex_1()
                            .h(px(21.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if sel {
                                gpui::Hsla::from(palette.accent_soft)
                            } else {
                                gpui::Hsla::from(palette.pill_bg)
                            })
                            .border_1()
                            .border_color(if sel {
                                with_alpha(palette.accent, 0.55)
                            } else {
                                gpui::Hsla::from(palette.border_subtle)
                            })
                            .hover(move |s| s.bg(hover_bg))
                            .text_size(px(10.0))
                            .text_color(if sel {
                                active_accent_text
                            } else {
                                palette.text_secondary
                            })
                            .child(lbl)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.adjustment.set_depth_focus(val);
                                this.schedule_live_adjustment_preview(false, cx);
                                this.schedule_debounced_full_res();
                            }))
                    })),
            );

            // Edge safety mode toggle: Natural Edge (default) vs Strong Bokeh (both preserve halo exclusion)
            let natural_edge = params.depth_natural_edge;
            spatial_sec = spatial_sec.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pb(px(3.0))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(palette.text_muted)
                            .child("边缘"),
                    )
                    .children([("自然边缘", true), ("强虚化", false)].into_iter().enumerate().map(
                        |(i, (lbl, mode_natural))| {
                            let sel = natural_edge == mode_natural;
                            div()
                                .id(("btn-depth-edge-mode", i))
                                .flex_1()
                                .h(px(21.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(if sel {
                                    gpui::Hsla::from(palette.accent_soft)
                                } else {
                                    gpui::Hsla::from(palette.pill_bg)
                                })
                                .border_1()
                                .border_color(if sel {
                                    with_alpha(palette.accent, 0.55)
                                } else {
                                    gpui::Hsla::from(palette.border_subtle)
                                })
                                .hover(move |s| s.bg(hover_bg))
                                .text_size(px(10.0))
                                .text_color(if sel {
                                    active_accent_text
                                } else {
                                    palette.text_secondary
                                })
                                .child(lbl)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.adjustment.set_depth_natural_edge(mode_natural);
                                    this.schedule_live_adjustment_preview(false, cx);
                                    this.schedule_debounced_full_res();
                                }))
                        },
                    )),
            );

            // 3. AI 暗光重构 + 4. NPU AI 降噪 (both smooth 120fps drag, load cleanly on release!)
            spatial_sec = spatial_sec
                .child(self.render_adjust_slider_row(AI_SPATIAL_SLIDERS[2], params, palette, cx));
            if let Some(r_status) = &self.retinex_status {
                spatial_sec = spatial_sec.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(if self.retinex_on_demand_in_flight {
                            active_accent_text
                        } else {
                            palette.text_muted
                        })
                        .truncate()
                        .child(r_status.clone()),
                );
            }
            spatial_sec = spatial_sec
                .child(self.render_adjust_slider_row(AI_SPATIAL_SLIDERS[3], params, palette, cx));

            if params.ai_denoise >= 70.0 {
                spatial_sec = spatial_sec.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(palette.text_muted)
                        .child("高强度降噪可能柔化微纹理，可按 \\ 随时对比原图"),
                );
            }

            // Compact live DRUNet NPU progress / quick-run status bar
            let denoise_busy = self.denoise_in_flight.is_some();
            if self.denoise_status.is_some() || params.ai_denoise > 0.5 || denoise_busy {
                spatial_sec = spatial_sec.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .pt(px(1.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.0))
                                .text_color(if denoise_busy {
                                    active_accent_text
                                } else {
                                    palette.text_muted
                                })
                                .child(
                                    self.denoise_status.clone().unwrap_or_else(|| {
                                        "保存副本时自动全分辨率 NPU 无缝分块降噪".to_string()
                                    }),
                                ),
                        )
                        .when(denoise_busy, |el| {
                            el.child(
                                div()
                                    .id("btn-cancel-denoise")
                                    .flex_shrink_0()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .bg(palette.pill_bg)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .hover(move |s| s.bg(hover_bg))
                                    .text_size(px(9.5))
                                    .text_color(palette.text_secondary)
                                    .child("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_preview_denoise();
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            }
        }
        col = col.child(spatial_sec);

        // 5. Section 3: 细节与暗角 (Default collapsed — 清晰度 / 去朦胧 / 边缘锐化 / 光学暗角 / 逆光 HDR 融合)
        let detail_open = self.adjustment.sec_detail_open;
        let mut detail_sec = div()
            .pt(px(3.5))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.render_accordion_header(
                "sec-hdr-detail",
                "细节与暗角",
                AdjustmentSection::Detail,
                detail_open,
                palette,
                cx,
            ));
        if detail_open {
            for spec in DETAIL_SLIDERS {
                detail_sec =
                    detail_sec.child(self.render_adjust_slider_row(*spec, params, palette, cx));
            }
        }
        col = col.child(detail_sec);

        // 6. Section 4: 色调曲线 (Default collapsed — Luma / R / G / B)
        let curve_open = self.adjustment.sec_curve_open;
        let mut curve_sec = div()
            .pt(px(3.5))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(self.render_accordion_header(
                "sec-hdr-curve",
                "色调曲线",
                AdjustmentSection::Curve,
                curve_open,
                palette,
                cx,
            ));
        if curve_open {
            curve_sec =
                curve_sec.child(self.render_tone_curve_editor(params, live_hist, palette, cx));
        }
        col = col.child(curve_sec);

        // 7. Section 5: HSL 分色与分离色调 (Default collapsed — 8-Ch HSL + OkLab Split Toning)
        let hsl_open = self.adjustment.sec_hsl_open;
        let mut hsl_sec = div()
            .pt(px(3.5))
            .border_t_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(self.render_accordion_header(
                "sec-hdr-hsl",
                "HSL 分色与分离色调",
                AdjustmentSection::HslSplit,
                hsl_open,
                palette,
                cx,
            ));
        if hsl_open {
            let active_ch = self.adjustment.active_hsl_channel;
            let ch_modified = !params.hsl.band(active_ch).is_identity();
            hsl_sec = hsl_sec
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(2.0))
                        .children(ALL_HSL_CHANNELS.into_iter().map(|ch| {
                            let sel = ch == active_ch;
                            let mod_band = !params.hsl.band(ch).is_identity();
                            div()
                                .id(("hsl-ch", ch as usize))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(3.0))
                                .cursor_pointer()
                                .on_hover(cx.listener(move |this, hovered, _, cx| {
                                    this.set_hover_tooltip(*hovered, ch.label_zh(), None, cx);
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.adjustment.active_hsl_channel = ch;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .size(px(20.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .border_2()
                                        .border_color(if sel {
                                            palette.text_primary
                                        } else {
                                            gpui::rgba(0x00000000)
                                        })
                                        .child(
                                            div()
                                                .size(px(13.0))
                                                .rounded_full()
                                                .bg(rgb(ch.swatch_hex())),
                                        ),
                                )
                                .child(div().size(px(3.5)).rounded_full().bg(if mod_band {
                                    palette.accent
                                } else {
                                    gpui::rgba(0x00000000)
                                }))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child(format!("当前通道：{}色", active_ch.label_zh())),
                        )
                        .when(ch_modified, |el| {
                            el.child(
                                div()
                                    .id("btn-reset-hsl-ch")
                                    .cursor_pointer()
                                    .text_size(px(10.5))
                                    .text_color(active_accent_text)
                                    .child("重置此色")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.adjustment.dispatch(
                                            AdjustmentAction::SetHslHue(active_ch),
                                            0.0,
                                        );
                                        this.adjustment.dispatch(
                                            AdjustmentAction::SetHslSat(active_ch),
                                            0.0,
                                        );
                                        this.adjustment.dispatch(
                                            AdjustmentAction::SetHslLum(active_ch),
                                            0.0,
                                        );
                                        this.schedule_live_adjustment_preview(false, cx);
                                        this.schedule_debounced_full_res();
                                    })),
                            )
                        }),
                );
            for spec in hsl_sliders_for(active_ch) {
                hsl_sec = hsl_sec.child(self.render_adjust_slider_row(spec, params, palette, cx));
            }
            hsl_sec = hsl_sec.child(
                div()
                    .pt(px(6.0))
                    .mt(px(2.0))
                    .border_t_1()
                    .border_color(palette.border_subtle)
                    .text_size(px(10.5))
                    .text_color(palette.text_muted)
                    .child("分离色调（阴影 / 高光染色）"),
            );
            for spec in SPLIT_TONING_SLIDERS {
                hsl_sec = hsl_sec.child(self.render_adjust_slider_row(*spec, params, palette, cx));
            }
        }
        col = col.child(hsl_sec);

        col
    }

    fn render_accordion_header(
        &self,
        id: &'static str,
        title: &'static str,
        section: AdjustmentSection,
        is_open: bool,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let enabled = self.adjustment.section_enabled(section);
        let has_edits = self.adjustment.section_has_edits(section);
        let hover_bg = palette.pill_hover;

        div()
            .flex()
            .items_center()
            .justify_between()
            .py(px(2.0))
            .child(
                div()
                    .id(id)
                    .flex_1()
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match section {
                            AdjustmentSection::Light => {
                                this.adjustment.sec_light_open = !this.adjustment.sec_light_open;
                            }
                            AdjustmentSection::Color => {
                                this.adjustment.sec_color_open = !this.adjustment.sec_color_open;
                            }
                            AdjustmentSection::AiSpatial => {
                                this.adjustment.sec_ai_spatial_open =
                                    !this.adjustment.sec_ai_spatial_open;
                            }
                            AdjustmentSection::Detail => {
                                this.adjustment.sec_detail_open = !this.adjustment.sec_detail_open;
                            }
                            AdjustmentSection::Curve => {
                                this.adjustment.sec_curve_open = !this.adjustment.sec_curve_open;
                            }
                            AdjustmentSection::HslSplit => {
                                this.adjustment.sec_hsl_open = !this.adjustment.sec_hsl_open;
                            }
                        }
                        cx.notify();
                    }))
                    .child(svg_icon(
                        if is_open {
                            icons::ICON_CHEVRON_DOWN
                        } else {
                            icons::ICON_CHEVRON_RIGHT
                        },
                        12.5,
                        palette.text_muted,
                    ))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(if enabled {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            })
                            .child(title),
                    )
                    .when(has_edits, |el| {
                        el.child(div().size(px(5.0)).rounded_full().bg(if enabled {
                            palette.accent
                        } else {
                            palette.text_muted
                        }))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .when(has_edits, |el| {
                        el.child(
                            div()
                                .id((id, 1usize))
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .text_color(palette.text_muted)
                                .hover(move |s| s.bg(hover_bg))
                                .child("归零")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.adjustment.reset_section(section);
                                    this.schedule_live_adjustment_preview(false, cx);
                                    this.schedule_debounced_full_res();
                                })),
                        )
                    })
                    .child(
                        div()
                            .id((id, 2usize))
                            .size(px(22.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| s.bg(hover_bg))
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tooltip(*hovered, "暂时关闭/开启此分区效果", None, cx);
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.adjustment.toggle_section_enabled(section);
                                this.schedule_live_adjustment_preview(false, cx);
                                this.schedule_debounced_full_res();
                            }))
                            .child(svg_icon(
                                if enabled {
                                    icons::ICON_EYE
                                } else {
                                    icons::ICON_EYE_OFF
                                },
                                13.0,
                                if enabled {
                                    palette.text_secondary
                                } else {
                                    palette.text_muted
                                },
                            )),
                    ),
            )
    }

    fn render_tone_curve_editor(
        &self,
        params: &lumaview_adjust::AdjustmentParams,
        live_hist: Option<&HistogramData>,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ch = self.adjustment.active_curve_channel;
        let pts = params.tone_curve.channel(ch).to_vec();
        let lut = sample_monotone_curve_lut(&pts);
        let curve_color = match ch {
            CurveChannel::Luma => palette.text_primary,
            CurveChannel::Red => rgb(0xEF4444),
            CurveChannel::Green => rgb(0x22C55E),
            CurveChannel::Blue => rgb(0x3B82F6),
        };
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };

        let box_w = 282.0f32;
        let box_h = 138.0f32;
        let bounds_arc = Arc::clone(&self.curve_canvas_bounds);
        let dragging_idx = self.curve_point_dragging;
        let grid_color = palette.border_subtle;
        let diag_color = with_alpha(palette.text_muted, 0.32);

        // Faint live histogram backdrop inside the curve editor (64 bins)
        let hist_heights: Vec<f32> = if let Some(hist) = live_hist {
            let max_v = hist.max_bin.max(1) as f32;
            let bins = match ch {
                CurveChannel::Luma => &hist.luma,
                CurveChannel::Red => &hist.r,
                CurveChannel::Green => &hist.g,
                CurveChannel::Blue => &hist.b,
            };
            (0..64)
                .map(|b| {
                    let s = b * 4;
                    let avg = (bins[s..s + 4].iter().sum::<u32>() as f32) / 4.0;
                    ((avg / max_v).sqrt() * (box_h - 10.0)).clamp(0.0, box_h - 10.0)
                })
                .collect()
        } else {
            Vec::new()
        };
        let hist_fill = with_alpha(curve_color, if palette.is_dark { 0.14 } else { 0.11 });

        let ch_pill = |id: &'static str, label: &'static str, target: CurveChannel, dot: gpui::Rgba| {
            let sel = ch == target;
            let hover_bg = palette.pill_hover;
            div()
                .id(id)
                .flex_1()
                .h(px(22.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .bg(if sel {
                    gpui::Hsla::from(palette.accent_soft)
                } else {
                    gpui::Hsla::from(palette.pill_bg)
                })
                .border_1()
                .border_color(if sel {
                    palette.accent
                } else {
                    palette.border_subtle
                })
                .when(!sel, |el| el.hover(move |s| s.bg(hover_bg)))
                .text_size(px(10.5))
                .text_color(if sel {
                    active_accent_text
                } else {
                    palette.text_secondary
                })
                .child(div().size(px(6.0)).rounded_full().bg(dot))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.adjustment.active_curve_channel = target;
                    cx.notify();
                }))
        };

        let preset_btn = |id: &'static str, label: &'static str, preset: CurvePreset| {
            let hover_bg = palette.pill_hover;
            div()
                .id(id)
                .flex_1()
                .h(px(21.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .bg(palette.pill_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .text_size(px(10.0))
                .text_color(palette.text_secondary)
                .hover(move |s| s.bg(hover_bg))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.adjustment.apply_curve_preset(preset);
                    this.schedule_live_adjustment_preview(false, cx);
                    this.schedule_debounced_full_res();
                }))
        };

        let mut curve_box = div()
            .id("tone-curve-canvas")
            .w(px(box_w))
            .h(px(box_h))
            .relative()
            .rounded(px(8.0))
            .overflow_hidden()
            .bg(palette.canvas_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let (left, top, width, height) = *this.curve_canvas_bounds.lock();
                    if width < 10.0 || height < 10.0 {
                        return;
                    }
                    let nx = ((f32::from(ev.position.x) - left) / width).clamp(0.0, 1.0);
                    let ny = (1.0 - (f32::from(ev.position.y) - top) / height).clamp(0.0, 1.0);
                    let idx = this.adjustment.pick_or_add_curve_point(nx, ny);
                    this.curve_point_dragging = Some(idx);
                    this.schedule_live_adjustment_preview(true, cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let (left, top, width, height) = *this.curve_canvas_bounds.lock();
                    if width < 10.0 || height < 10.0 {
                        return;
                    }
                    let nx = ((f32::from(ev.position.x) - left) / width).clamp(0.0, 1.0);
                    let ny = (1.0 - (f32::from(ev.position.y) - top) / height).clamp(0.0, 1.0);
                    if this.adjustment.remove_curve_point_near(nx, ny) {
                        this.schedule_live_adjustment_preview(false, cx);
                        this.schedule_debounced_full_res();
                        cx.notify();
                    }
                }),
            );

        // Live faint histogram backdrop bars
        if !hist_heights.is_empty() {
            let mut bg_bars = div()
                .absolute()
                .inset_0()
                .flex()
                .items_end()
                .gap(px(0.5));
            for h_px in hist_heights {
                bg_bars = bg_bars.child(div().flex_1().h(px(h_px)).bg(hist_fill));
            }
            curve_box = curve_box.child(bg_bars);
        }

        // Vector 4x4 grid + diagonal guide + smooth GPU-antialiased Hermite curve stroke
        curve_box = curve_box.child(
            canvas(
                move |bounds, _window, _cx| {
                    *bounds_arc.lock() = (
                        f32::from(bounds.origin.x),
                        f32::from(bounds.origin.y),
                        f32::from(bounds.size.width).max(1.0),
                        f32::from(bounds.size.height).max(1.0),
                    );
                },
                move |bounds, _, window, _cx| {
                    let x0 = f32::from(bounds.origin.x);
                    let y0 = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);

                    // 4x4 subtle quarter gridlines
                    for i in 1..4 {
                        let t = i as f32 * 0.25;
                        let mut vg = PathBuilder::stroke(px(1.0));
                        vg.move_to(Point::new(px(x0 + w * t), px(y0)));
                        vg.line_to(Point::new(px(x0 + w * t), px(y0 + h)));
                        if let Ok(path) = vg.build() {
                            window.paint_path(path, grid_color);
                        }
                        let mut hg = PathBuilder::stroke(px(1.0));
                        hg.move_to(Point::new(px(x0), px(y0 + h * t)));
                        hg.line_to(Point::new(px(x0 + w), px(y0 + h * t)));
                        if let Ok(path) = hg.build() {
                            window.paint_path(path, grid_color);
                        }
                    }

                    // Diagonal identity reference line
                    let mut diag = PathBuilder::stroke(px(1.0));
                    diag.move_to(point(px(x0), px(y0 + h)));
                    diag.line_to(point(px(x0 + w), px(y0)));
                    if let Ok(path) = diag.build() {
                        window.paint_path(path, diag_color);
                    }

                    // Crisp Fritsch-Carlson Hermite spline curve (64 samples)
                    let mut stroke = PathBuilder::stroke(px(2.0));
                    for s in 0..=64 {
                        let u = s as f32 / 64.0;
                        let idx = ((u * 255.0).round() as usize).min(255);
                        let v = lut[idx];
                        let px_x = x0 + u * w;
                        let px_y = y0 + (1.0 - v) * h;
                        let pt = point(px(px_x), px(px_y));
                        if s == 0 {
                            stroke.move_to(pt);
                        } else {
                            stroke.line_to(pt);
                        }
                    }
                    if let Ok(path) = stroke.build() {
                        window.paint_path(path, curve_color);
                    }
                },
            )
            .absolute()
            .inset_0(),
        );

        // Control point handles
        for (idx, pt) in pts.iter().enumerate() {
            let cx_px = (pt.x * box_w - 4.5).clamp(0.0, box_w - 9.0);
            let cy_px = ((1.0 - pt.y) * box_h - 4.5).clamp(0.0, box_h - 9.0);
            let is_drag = dragging_idx == Some(idx);
            curve_box = curve_box.child(
                div()
                    .absolute()
                    .left(px(cx_px))
                    .top(px(cy_px))
                    .size(px(9.0))
                    .rounded_full()
                    .bg(if is_drag {
                        palette.accent
                    } else if palette.is_dark {
                        rgb(0xFFFFFF)
                    } else {
                        curve_color
                    })
                    .border_2()
                    .border_color(if is_drag {
                        rgb(0xFFFFFF)
                    } else {
                        palette.surface
                    })
                    .shadow_sm(),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(ch_pill("curve-ch-l", "综合", CurveChannel::Luma, palette.text_primary))
                    .child(ch_pill("curve-ch-r", "红", CurveChannel::Red, rgb(0xEF4444)))
                    .child(ch_pill("curve-ch-g", "绿", CurveChannel::Green, rgb(0x22C55E)))
                    .child(ch_pill("curve-ch-b", "蓝", CurveChannel::Blue, rgb(0x3B82F6))),
            )
            .child(curve_box)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(preset_btn("curve-pre-lin", "线性还原", CurvePreset::Linear))
                    .child(preset_btn("curve-pre-s", "轻 S 对比", CurvePreset::LightS))
                    .child(preset_btn("curve-pre-fade", "胶片褪黑", CurvePreset::FilmFade)),
            )
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(palette.text_muted)
                    .child("左键点击加点并平滑拖动 · 右键点击控制点删除"),
            )
    }

    fn render_adjust_slider_row(
        &self,
        spec: AdjustmentSliderSpec,
        params: &lumaview_adjust::AdjustmentParams,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let value = spec.action.value_from(params);
        let modified = spec.action.is_modified(params);
        let ratio = spec.value_to_ratio(value);
        let value_text = spec.format_value(value);

        // Use measured actual painted track width (falls back cleanly to 274px) so sliders
        // fit BOTH Pro tab (294px) and AI Master cards (276px) with zero border overflow!
        let track_w = self
            .adjust_slider_bounds
            .lock()
            .get(&spec.action)
            .map(|&(_, w)| w)
            .filter(|&w| w > 40.0)
            .unwrap_or(274.0f32);
        let thumb_d = 12.0f32;
        let thumb_x = (ratio * (track_w - thumb_d)).clamp(0.0, track_w - thumb_d);

        let (fill_left, fill_w) = if spec.bipolar {
            let center_x = track_w * 0.5;
            let thumb_center = thumb_x + thumb_d * 0.5;
            if thumb_center >= center_x {
                (center_x, (thumb_center - center_x).max(0.0))
            } else {
                (thumb_center, (center_x - thumb_center).max(0.0))
            }
        } else {
            (0.0, (thumb_x + thumb_d * 0.5).max(0.0))
        };

        let bounds_map = Arc::clone(&self.adjust_slider_bounds);
        let action = spec.action;
        let step = spec.step;
        let hover_bg = palette.pill_hover;
        let reset_val = action.default_reset_value();
        let active_accent_text = if palette.is_dark {
            rgb(0xC4B5FD)
        } else {
            palette.accent
        };

        // Unified thumb styling across BOTH Light and Dark themes (never pitch-black in Light!)
        let is_dragging = self.adjust_slider_dragging == Some(action);
        let (thumb_bg, thumb_border) = if modified || is_dragging {
            (palette.accent, palette.surface)
        } else if palette.is_dark {
            (rgb(0xDCE3EC), palette.surface)
        } else {
            (rgb(0xFFFFFF), palette.border)
        };

        let stepper_btn = |sub_id: usize, glyph: &'static str, delta: f32| {
            div()
                .id((spec.id, sub_id))
                .w(px(17.0))
                .h(px(17.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(if palette.is_dark {
                    palette.text_muted
                } else {
                    palette.text_secondary
                })
                .hover(move |s| s.bg(hover_bg))
                .child(glyph)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.adjustment.nudge(action, delta);
                    this.after_adjust_slider_committed(action, cx);
                }))
        };

        // Colored visual rail for photographic sliders (Temp / Tint / Rainbow Hue)
        let rail_el = match spec.rail {
            SliderRailStyle::Standard => div()
                .w_full()
                .h(px(3.5))
                .rounded_full()
                .bg(palette.slider_track),
            SliderRailStyle::TempWarmCool => {
                let stops = [0x3B82F6u32, 0x60A5FA, 0x94A3B8, 0xFBBF24, 0xF59E0B];
                let mut bar = div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .overflow_hidden()
                    .flex();
                for c in stops {
                    bar = bar.child(div().flex_1().h_full().bg(with_alpha(rgb(c), 0.72)));
                }
                bar
            }
            SliderRailStyle::TintGreenMagenta => {
                let stops = [0x22C55Eu32, 0x4ADE80, 0x94A3B8, 0xF472B6, 0xEC4899];
                let mut bar = div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .overflow_hidden()
                    .flex();
                for c in stops {
                    bar = bar.child(div().flex_1().h_full().bg(with_alpha(rgb(c), 0.72)));
                }
                bar
            }
            SliderRailStyle::HueRainbow => {
                let stops = [
                    0xEF4444u32,
                    0xF59E0B,
                    0x22C55E,
                    0x06B6D4,
                    0x3B82F6,
                    0xA855F7,
                    0xEC4899,
                ];
                let mut bar = div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .overflow_hidden()
                    .flex();
                for c in stops {
                    bar = bar.child(div().flex_1().h_full().bg(with_alpha(rgb(c), 0.78)));
                }
                bar
            }
        };

        div()
            .flex()
            .flex_col()
            .gap(px(1.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(if modified {
                                        palette.text_primary
                                    } else {
                                        palette.text_secondary
                                    })
                                    .child(spec.label),
                            )
                            .when(is_dragging && action.defers_render_until_release(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(active_accent_text)
                                        .child("松手加载"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.5))
                            .child(
                                div()
                                    .id((spec.id, 3usize))
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .text_size(px(10.5))
                                    .text_color(if modified {
                                        active_accent_text
                                    } else {
                                        palette.text_muted
                                    })
                                    .when(modified, |el| {
                                        el.cursor_pointer()
                                            .bg(palette.accent_soft)
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                                this.set_hover_tooltip(
                                                    *hovered,
                                                    "点击将此项归零",
                                                    None,
                                                    cx,
                                                );
                                            }))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.active_tooltip = None;
                                                this.adjustment.dispatch(action, reset_val);
                                                this.after_adjust_slider_committed(action, cx);
                                            }))
                                    })
                                    .child(value_text),
                            )
                            .child(stepper_btn(1, "−", -step))
                            .child(stepper_btn(2, "+", step)),
                    ),
            )
            .child(
                div()
                    .id((spec.id, 4usize))
                    .w_full()
                    .h(px(17.0))
                    .relative()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                            if ev.click_count >= 2 {
                                this.adjust_slider_dragging = None;
                                this.adjustment.dispatch(action, reset_val);
                                this.after_adjust_slider_committed(action, cx);
                                return;
                            }
                            let click_x = f32::from(ev.position.x);
                            this.adjust_slider_dragging = Some(action);
                            this.update_adjust_slider_from_x(action, click_x, cx);
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _window, _cx| {
                                bounds_map.lock().insert(
                                    action,
                                    (
                                        f32::from(bounds.origin.x),
                                        f32::from(bounds.size.width).max(1.0),
                                    ),
                                );
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(rail_el)
                    .when(spec.bipolar, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(track_w * 0.5 - 0.75))
                                .top(px(3.5))
                                .w(px(1.5))
                                .h(px(10.0))
                                .rounded_full()
                                .bg(palette.border),
                        )
                    })
                    .when(spec.rail == SliderRailStyle::Standard && fill_w > 0.5, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(fill_left))
                                .w(px(fill_w))
                                .h(px(3.5))
                                .rounded_full()
                                .bg(palette.accent),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .left(px(thumb_x))
                            .w(px(thumb_d))
                            .h(px(thumb_d))
                            .rounded_full()
                            .bg(thumb_bg)
                            .border_2()
                            .border_color(thumb_border)
                            .shadow_sm(),
                    ),
            )
    }
}

fn render_compact_histogram(hist: &HistogramData, palette: &ThemePalette) -> impl IntoElement {
    let max_val = hist.max_bin.max(1) as f32;
    let bar_max_h = 36.0f32;
    let mut bars = div()
        .h(px(46.0))
        .w_full()
        .px(px(5.0))
        .pt(px(4.0))
        .pb(px(3.0))
        .rounded(px(8.0))
        .bg(palette.canvas_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_end()
        .gap(px(0.5));

    let luma_fill = if palette.is_dark {
        with_alpha(rgb(0xE2E8F0), 0.30)
    } else {
        with_alpha(rgb(0x475569), 0.24)
    };

    for bucket in 0..64 {
        let s = bucket * 4;
        let r_avg = (hist.r[s..s + 4].iter().sum::<u32>() as f32) / 4.0;
        let g_avg = (hist.g[s..s + 4].iter().sum::<u32>() as f32) / 4.0;
        let b_avg = (hist.b[s..s + 4].iter().sum::<u32>() as f32) / 4.0;
        let l_avg = (hist.luma[s..s + 4].iter().sum::<u32>() as f32) / 4.0;

        let h_r = ((r_avg / max_val).sqrt() * bar_max_h).clamp(0.0, bar_max_h);
        let h_g = ((g_avg / max_val).sqrt() * bar_max_h).clamp(0.0, bar_max_h);
        let h_b = ((b_avg / max_val).sqrt() * bar_max_h).clamp(0.0, bar_max_h);
        let h_l = ((l_avg / max_val).sqrt() * bar_max_h).clamp(1.0, bar_max_h);

        let mut channels = [
            (h_r, with_alpha(rgb(0xEF4444), 0.42)),
            (h_g, with_alpha(rgb(0x22C55E), 0.42)),
            (h_b, with_alpha(rgb(0x3B82F6), 0.45)),
        ];
        channels.sort_by(|a, b| b.0.total_cmp(&a.0));

        let mut col = div().flex_1().h(px(bar_max_h)).relative().child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(h_l))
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
                        .bg(ch_col),
                );
            }
        }
        bars = bars.child(col);
    }
    bars
}
