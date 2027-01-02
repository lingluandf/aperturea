//! Strongly-typed Settings state, responsive layout modes, effect tiers, and live status summaries.

use lumaview_core::config::{
    AdjustmentExportFormat, AppConfig, OpenFolderMode, PairedDeletePolicy, PairedDragPolicy,
    SmartColorEngine, ThemeMode,
};

use crate::icons;

/// Strongly-typed Settings modal tabs (eliminates raw `usize` fallthrough bugs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    #[default]
    DragAndPair,
    Cache,
    Associations,
    Appearance,
    SmartColor,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 5] = [
        SettingsTab::DragAndPair,
        SettingsTab::Cache,
        SettingsTab::Associations,
        SettingsTab::Appearance,
        SettingsTab::SmartColor,
    ];

    /// Maps a numeric index to a `SettingsTab`, safely falling back to `DragAndPair`
    /// on any out-of-range value rather than leaking into the last match arm.
    pub const fn from_index(index: usize) -> Self {
        match index {
            0 => Self::DragAndPair,
            1 => Self::Cache,
            2 => Self::Associations,
            3 => Self::Appearance,
            4 => Self::SmartColor,
            _ => Self::DragAndPair,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::DragAndPair => 0,
            Self::Cache => 1,
            Self::Associations => 2,
            Self::Appearance => 3,
            Self::SmartColor => 4,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::DragAndPair => "拖拽与配对",
            Self::Cache => "高速缓存",
            Self::Associations => "默认打开方式",
            Self::Appearance => "外观与体验",
            Self::SmartColor => "智能调色与 AI",
        }
    }

    pub const fn icon(self) -> &'static [u8] {
        match self {
            Self::DragAndPair => icons::ICON_DRAG_COPY,
            Self::Cache => icons::ICON_DISK,
            Self::Associations => icons::ICON_LINK_PATH,
            Self::Appearance => icons::ICON_SETTINGS,
            Self::SmartColor => icons::ICON_SPARKLES,
        }
    }

    /// Independent scroll container ID per tab so switching tabs preserves each page's
    /// scroll offset and never carries over scroll position from another tab.
    pub const fn scroll_id(self) -> &'static str {
        match self {
            Self::DragAndPair => "settings-scroll-drag",
            Self::Cache => "settings-scroll-cache",
            Self::Associations => "settings-scroll-assoc",
            Self::Appearance => "settings-scroll-appearance",
            Self::SmartColor => "settings-scroll-ai",
        }
    }

    /// Steps backward (`-1`) or forward (`+1`) along the tab strip, clamped cleanly at ends.
    pub fn step(self, delta: isize) -> Self {
        let next = (self.index() as isize + delta).clamp(0, (Self::ALL.len() - 1) as isize);
        Self::from_index(next as usize)
    }
}

/// Undoable snapshot for high-risk settings mutations surfaced via an interactive Undo Toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsUndoAction {
    RamBudgetMb(u32),
    PairingEnabled(bool),
    PairedDragPolicy(PairedDragPolicy),
    PairedDeletePolicy(PairedDeletePolicy),
    OpenFolderMode(OpenFolderMode),
    ExportFormat(AdjustmentExportFormat),
    SmartColorEngine(SmartColorEngine),
}

/// Responsive layout mode for the Settings modal:
/// - Wide windows (`modal_w >= 640px`): Left category sidebar with icons & live status hints
/// - Narrow windows (`modal_w < 640px`): Scrollable horizontal top tab bar
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsLayoutMode {
    Sidebar,
    TopTabs,
}

impl SettingsLayoutMode {
    /// Window minimum width is 680px (`modal_w = 640px`), so placing the sidebar breakpoint
    /// at `680px` (`viewport_w >= 720px`) ensures narrow windows cleanly degrade to TopTabs.
    pub const SIDEBAR_BREAKPOINT_PX: f32 = 680.0;

    pub fn for_modal_width(modal_width_px: f32) -> Self {
        if modal_width_px >= Self::SIDEBAR_BREAKPOINT_PX {
            Self::Sidebar
        } else {
            Self::TopTabs
        }
    }
}

/// Communicates how a setting takes effect so users know whether changes apply immediately,
/// trigger a background rescan, or require explicit second-step confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsEffectTier {
    Immediate,
    Deferred,
    RequiresConfirm,
}

impl SettingsEffectTier {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Immediate => "即时生效",
            Self::Deferred => "重扫/下次生效",
            Self::RequiresConfirm => "需二次确认",
        }
    }
}

/// Concise live status summary shown underneath each category in wide sidebar navigation.
pub fn tab_status_summary(
    tab: SettingsTab,
    cfg: &AppConfig,
    safe_ram_cap_mb: u32,
    registered_ext_count: usize,
) -> String {
    match tab {
        SettingsTab::DragAndPair => match cfg.paired_drag_policy {
            PairedDragPolicy::PreferJpg => "JPG 优先".to_string(),
            PairedDragPolicy::PreferRaw => "RAW 原片".to_string(),
            PairedDragPolicy::FollowActiveLayer => "跟随图层".to_string(),
            PairedDragPolicy::BothFiles => "RAW+JPG 双文件".to_string(),
        },
        SettingsTab::Cache => {
            let eff = cfg.cache.ram_budget_mb.clamp(512, safe_ram_cap_mb);
            format!("内存 {:.1} GB", eff as f32 / 1024.0)
        }
        SettingsTab::Associations => format!("已注册 {registered_ext_count} 种格式"),
        SettingsTab::Appearance => {
            let theme = match cfg.theme {
                ThemeMode::Dark => "暗色暗房",
                ThemeMode::Light => "浅色明室",
            };
            if cfg.reduced_motion {
                format!("{theme} · 减动效")
            } else {
                theme.to_string()
            }
        }
        SettingsTab::SmartColor => match cfg.smart_color_engine {
            SmartColorEngine::LocalAdaptiveLut => "本地 AI LUT".to_string(),
            SmartColorEngine::CloudVisionLlm => "云端视觉模型".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_responsive_layout_switches_cleanly_at_breakpoint() {
        assert_eq!(
            SettingsLayoutMode::for_modal_width(740.0),
            SettingsLayoutMode::Sidebar
        );
        assert_eq!(
            SettingsLayoutMode::for_modal_width(680.0),
            SettingsLayoutMode::Sidebar
        );
        assert_eq!(
            SettingsLayoutMode::for_modal_width(640.0),
            SettingsLayoutMode::TopTabs
        );
        assert_eq!(
            SettingsLayoutMode::for_modal_width(420.0),
            SettingsLayoutMode::TopTabs
        );
    }

    #[test]
    fn tab_status_summary_reflects_live_config_values() {
        let mut cfg = AppConfig::default();
        cfg.cache.ram_budget_mb = 2048;
        assert_eq!(
            tab_status_summary(SettingsTab::DragAndPair, &cfg, 4096, 12),
            "JPG 优先"
        );
        assert_eq!(
            tab_status_summary(SettingsTab::Cache, &cfg, 4096, 12),
            "内存 2.0 GB"
        );
        assert_eq!(
            tab_status_summary(SettingsTab::Associations, &cfg, 4096, 12),
            "已注册 12 种格式"
        );
        cfg.reduced_motion = true;
        assert_eq!(
            tab_status_summary(SettingsTab::Appearance, &cfg, 4096, 12),
            "暗色暗房 · 减动效"
        );
        cfg.smart_color_engine = SmartColorEngine::CloudVisionLlm;
        assert_eq!(
            tab_status_summary(SettingsTab::SmartColor, &cfg, 4096, 12),
            "云端视觉模型"
        );
    }
}
