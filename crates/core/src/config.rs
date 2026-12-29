//! Persistent TOML configuration for LumaView.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sysinfo::System;

use crate::scanner::{SortKey, SortOrder};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairedDragPolicy {
    PreferRaw,
    PreferJpg,
    FollowActiveLayer,
    BothFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StandaloneRawDragPolicy {
    OriginalRaw,
    ExtractEmbeddedJpg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairedDeletePolicy {
    BothFiles,
    ActiveOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheBudgetConfig {
    /// L2 RAM display-proxy & full-res budget in MiB (default: 25% of system RAM, clamped 1536..=4096).
    pub ram_budget_mb: u32,
    /// L3 persistent NVMe disk cache cap in MiB (default: 2048).
    pub disk_cache_mb: u32,
    /// Forward prefetch radius in active scroll direction (default: 10).
    pub prefetch_ahead: usize,
    /// Backward prefetch radius opposite to active scroll direction (default: 3).
    pub prefetch_behind: usize,
}

/// Total installed physical RAM in MiB.
pub fn total_system_ram_mb() -> u32 {
    let mut sys = System::new();
    sys.refresh_memory();
    (sys.total_memory() / (1024 * 1024)) as u32
}

/// Hard hardware-safe upper bound for L2 decoded-frame RAM cache in MiB.
/// Keeps L2 <= 20% of total physical RAM (clamped 1024..=12288 MiB) so unified-memory
/// laptops (e.g. 16 GB shared with integrated Arc/Radeon GPU) always keep >= 12 GB free
/// for Windows + iGPU VRAM and can never freeze under swap thrashing.
pub fn safe_ram_budget_cap_mb_for_total(total_ram_mb: u32) -> u32 {
    (total_ram_mb / 5).clamp(1024, 12288)
}

pub fn safe_ram_budget_cap_mb() -> u32 {
    safe_ram_budget_cap_mb_for_total(total_system_ram_mb())
}

impl CacheBudgetConfig {
    /// Returns the effective L2 RAM cache budget in MiB clamped to hardware safety limits.
    pub fn effective_ram_budget_mb(&self) -> u32 {
        self.ram_budget_mb.clamp(512, safe_ram_budget_cap_mb())
    }

    pub fn effective_ram_budget_bytes(&self) -> usize {
        (self.effective_ram_budget_mb() as usize) * 1024 * 1024
    }
}

impl Default for CacheBudgetConfig {
    fn default() -> Self {
        let auto_ram_mb = (total_system_ram_mb() / 5).clamp(1536, 4096);
        Self {
            ram_budget_mb: auto_ram_mb,
            disk_cache_mb: 2048,
            prefetch_ahead: 10,
            prefetch_behind: 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeMode,
    pub pairing_enabled: bool,
    pub paired_drag_policy: PairedDragPolicy,
    pub standalone_raw_drag_policy: StandaloneRawDragPolicy,
    pub paired_delete_policy: PairedDeletePolicy,
    pub first_run_prompt_completed: bool,
    pub show_filmstrip: bool,
    pub brand_accent_enabled: bool,
    pub reduced_motion: bool,
    pub single_instance: bool,
    pub sticky_true_raw: bool,
    pub sort_key: SortKey,
    pub sort_order: SortOrder,
    pub slideshow_interval_secs: u32,
    pub custom_external_editor: Option<PathBuf>,
    pub window_width: u32,
    pub window_height: u32,
    pub window_maximized: bool,
    pub cache: CacheBudgetConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            pairing_enabled: true,
            paired_drag_policy: PairedDragPolicy::PreferJpg,
            standalone_raw_drag_policy: StandaloneRawDragPolicy::OriginalRaw,
            paired_delete_policy: PairedDeletePolicy::BothFiles,
            first_run_prompt_completed: false,
            show_filmstrip: true,
            brand_accent_enabled: true,
            reduced_motion: false,
            single_instance: true,
            sticky_true_raw: false,
            sort_key: SortKey::Name,
            sort_order: SortOrder::Asc,
            slideshow_interval_secs: 3,
            custom_external_editor: None,
            window_width: 1280,
            window_height: 820,
            window_maximized: false,
            cache: CacheBudgetConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn clamped_window_size(&self) -> (u32, u32) {
        (
            self.window_width.clamp(680, 7680),
            self.window_height.clamp(460, 4320),
        )
    }
}

pub fn config_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LumaView")
        .join("config.toml")
}

pub fn disk_cache_db_path() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LumaView")
        .join("cache")
        .join("lumaview_cache.redb")
}

pub fn temp_drag_export_dir() -> PathBuf {
    std::env::temp_dir().join("LumaView_DragExports")
}

pub fn logs_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LumaView")
        .join("logs")
}

pub fn load_config() -> AppConfig {
    let path = config_file_path();
    let Ok(content) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    toml::from_str(&content).unwrap_or_default()
}

pub fn save_config(cfg: &AppConfig) -> io::Result<()> {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(cfg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_toml_defaults_window_bounds_and_clamps() {
        let cfg: AppConfig = toml::from_str("theme = \"Light\"\n").expect("parse legacy toml");
        assert_eq!(cfg.clamped_window_size(), (1280, 820));
        assert!(!cfg.window_maximized);

        let tiny = AppConfig {
            window_width: 100,
            window_height: 99999,
            ..AppConfig::default()
        };
        assert_eq!(tiny.clamped_window_size(), (680, 4320));
    }

    #[test]
    fn safe_ram_budget_cap_prevents_unified_memory_oom() {
        // 16 GB unified-GPU laptop (~16005 MiB) -> capped at ~3201 MiB (~183 2.5K HD frames!)
        assert_eq!(safe_ram_budget_cap_mb_for_total(16005), 3201);
        // 32 GB desktop -> 6553 MiB
        assert_eq!(safe_ram_budget_cap_mb_for_total(32768), 6553);
        // 64 GB workstation -> capped at 12288 MiB
        assert_eq!(safe_ram_budget_cap_mb_for_total(65536), 12288);
        // 8 GB laptop -> 1638 MiB
        assert_eq!(safe_ram_budget_cap_mb_for_total(8192), 1638);
    }
}
