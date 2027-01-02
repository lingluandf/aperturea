//! Persistent TOML configuration for LumaView.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdjustmentSaveMode {
    AskEveryTime,
    Desktop,
    Subfolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdjustmentExportFormat {
    Png,
    Jpeg,
    Tiff,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GalleryLayoutMode {
    /// Original aspect-ratio staggered waterfall columns (zero cropping, Eagle/Pinterest style).
    #[default]
    Masonry,
    /// Original aspect-ratio full-width equal-height rows (zero cropping, Google Photos style).
    Justified,
    /// Classic uniform 1:1 square grid.
    SquareGrid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenFolderMode {
    #[default]
    Gallery,
    Viewer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SmartColorEngine {
    /// Route 2: Local ultra-light Image-Adaptive 3D LUT / NPU-GPU AI Master Agent (offline, free, millisecond speed).
    #[default]
    LocalAdaptiveLut,
    /// Cloud OpenAI-compatible Vision LLM (semantic understanding, configurable API).
    CloudVisionLlm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiAcceleratorMode {
    /// Automatic best hardware: NPU on AI laptops (low power), DirectML GPU on NVIDIA/AMD/Intel GPUs, CPU fallback.
    #[default]
    Auto,
    /// Prefer NPU first (Intel AI Boost NPU), then DirectML GPU, then CPU.
    PreferNpu,
    /// Prefer GPU via DirectML (DirectX 12 — NVIDIA RTX, AMD Radeon, Intel Arc).
    PreferGpu,
    /// CPU only (disable NPU/GPU acceleration).
    CpuOnly,
}

impl AiAcceleratorMode {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Auto => "自动最优",
            Self::PreferNpu => "优先 NPU",
            Self::PreferGpu => "优先 GPU",
            Self::CpuOnly => "仅 CPU",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudVisionConfig {
    /// OpenAI-compatible base URL (default: `https://api.deepseek.com/v1`; supports any compatible endpoint).
    pub base_url: String,
    /// API Key for cloud OpenAI-compatible endpoint (optional for local Ollama).
    pub api_key: String,
    /// Vision-capable model name (default: `deepseek-flash`; e.g. `qwen-vl-max`, `glm-4v-flash`, `qwen2.5vl:7b`).
    pub model: String,
    /// Optional user default grading style instruction (e.g. "通透自然人像").
    pub style_hint: String,
    /// Request timeout in seconds (10..=120).
    pub timeout_secs: u32,
}

impl Default for CloudVisionConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: String::new(),
            model: "deepseek-flash".to_string(),
            style_hint: String::new(),
            timeout_secs: 45,
        }
    }
}

impl CloudVisionConfig {
    pub fn completions_endpoint(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return "https://api.deepseek.com/v1/chat/completions".to_string();
        }
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }

    pub fn is_ready(&self) -> bool {
        let base = self.base_url.trim();
        let model = self.model.trim();
        if base.is_empty() || model.is_empty() {
            return false;
        }
        let is_local = base.contains("127.0.0.1")
            || base.contains("localhost")
            || base.contains("0.0.0.0");
        is_local || !self.api_key.trim().is_empty()
    }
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
    /// Default destination policy for adjusted-image export.
    pub adjustment_save_mode: AdjustmentSaveMode,
    /// Folder name used when `adjustment_save_mode` is `Subfolder`.
    pub adjustment_subfolder: String,
    pub adjustment_export_format: AdjustmentExportFormat,
    /// JPEG quality used by adjusted export, clamped to 60..=100 at the call site.
    pub adjustment_jpeg_quality: u8,
    /// Preferred smart color grading engine (Local Adaptive 3D LUT vs Cloud Vision LLM).
    pub smart_color_engine: SmartColorEngine,
    /// Whether the user has already chosen or dismissed the smart color engine preference.
    pub smart_color_engine_chosen: bool,
    /// User-configured OpenAI-compatible Vision LLM settings.
    pub cloud_vision: CloudVisionConfig,
    /// Enable local Intel NPU / ONNX Runtime semantic AI acceleration when model pack is installed.
    #[serde(default = "default_true_cfg")]
    pub npu_ai_enabled: bool,
    /// Cross-vendor hardware accelerator routing (Auto / PreferNpu / PreferGpu DirectML / CpuOnly).
    #[serde(default)]
    pub ai_accelerator: AiAcceleratorMode,
    /// Persistent gallery thumbnail card edge size in logical pixels (`72..=400`).
    #[serde(default = "default_gallery_thumb_size")]
    pub gallery_thumb_size: u32,
    /// Gallery card arrangement mode (`SquareGrid` or aspect-ratio preserving `Justified`).
    #[serde(default)]
    pub gallery_layout: GalleryLayoutMode,
    /// Whether opening a directory enters the Gallery grid first or jumps straight to single-image Viewer.
    #[serde(default)]
    pub open_folder_in: OpenFolderMode,
    /// Recently visited folders shown in the gallery sidebar (most recent first, max 8).
    #[serde(default)]
    pub recent_folders: Vec<PathBuf>,
    /// Whether the one-time Viewer discovery hint pointing to the top-bar Gallery switcher was shown.
    #[serde(default)]
    pub gallery_hint_shown: bool,
}

fn default_true_cfg() -> bool {
    true
}

fn default_gallery_thumb_size() -> u32 {
    crate::gallery_layout::GALLERY_DEFAULT_SIZE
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
            adjustment_save_mode: AdjustmentSaveMode::AskEveryTime,
            adjustment_subfolder: "Aperturea 调色导出".to_string(),
            adjustment_export_format: AdjustmentExportFormat::Png,
            adjustment_jpeg_quality: 95,
            smart_color_engine: SmartColorEngine::LocalAdaptiveLut,
            smart_color_engine_chosen: false,
            cloud_vision: CloudVisionConfig::default(),
            npu_ai_enabled: true,
            ai_accelerator: AiAcceleratorMode::Auto,
            gallery_thumb_size: crate::gallery_layout::GALLERY_DEFAULT_SIZE,
            gallery_layout: GalleryLayoutMode::SquareGrid,
            open_folder_in: OpenFolderMode::Gallery,
            recent_folders: Vec::new(),
            gallery_hint_shown: false,
        }
    }
}

impl AppConfig {
    pub fn clamped_gallery_thumb_size(&self) -> u32 {
        crate::gallery_layout::clamp_thumb_size(self.gallery_thumb_size)
    }

    pub fn record_recent_folder(&mut self, dir: &Path) {
        self.recent_folders.retain(|existing| {
            #[cfg(windows)]
            {
                !existing
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&dir.to_string_lossy())
            }
            #[cfg(not(windows))]
            {
                existing != dir
            }
        });
        self.recent_folders.insert(0, dir.to_path_buf());
        self.recent_folders.truncate(8);
    }
    /// Effective hardware acceleration preference (honoring legacy `npu_ai_enabled = false`).
    pub fn effective_ai_accelerator(&self) -> AiAcceleratorMode {
        if !self.npu_ai_enabled && self.ai_accelerator == AiAcceleratorMode::Auto {
            AiAcceleratorMode::CpuOnly
        } else {
            self.ai_accelerator
        }
    }
    pub fn clamped_window_size(&self) -> (u32, u32) {
        (
            self.window_width.clamp(680, 7680),
            self.window_height.clamp(460, 4320),
        )
    }

    pub fn sanitized_adjustment_subfolder(&self) -> String {
        sanitize_subfolder_name(&self.adjustment_subfolder)
    }

    /// Normalizes out-of-range, corrupt, or legacy configuration fields on startup so
    /// every UI control, cache budget, and background task starts from a valid invariant.
    pub fn validate_and_normalize(&mut self) {
        let (w, h) = self.clamped_window_size();
        self.window_width = w;
        self.window_height = h;
        self.gallery_thumb_size = self.clamped_gallery_thumb_size();
        self.slideshow_interval_secs = self.slideshow_interval_secs.clamp(1, 60);
        self.adjustment_jpeg_quality = self.adjustment_jpeg_quality.clamp(50, 100);
        self.adjustment_subfolder = sanitize_subfolder_name(&self.adjustment_subfolder);
        self.cloud_vision.timeout_secs = self.cloud_vision.timeout_secs.clamp(10, 120);
        self.cache.ram_budget_mb = self.cache.ram_budget_mb.clamp(512, 16_384);
        if self.recent_folders.len() > 8 {
            self.recent_folders.truncate(8);
        }
    }
}

/// Ensures a user-configured export subfolder name is a single safe directory name
/// without path traversal or invalid Windows path characters.
pub fn sanitize_subfolder_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let cleaned = cleaned.replace("..", "");
    let cleaned = cleaned.trim_matches(|c| c == '.' || c == ' ').to_string();
    if cleaned.is_empty() {
        "Aperturea 调色导出".to_string()
    } else {
        cleaned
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

/// User custom `.cube` / HaldCLUT `.png` film LUT folder (`%APPDATA%\LumaView\luts`).
pub fn user_luts_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LumaView")
        .join("luts")
}

/// On-demand local NPU/ONNX semantic AI model folder (`%APPDATA%\LumaView\models`).
pub fn ai_models_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LumaView")
        .join("models")
}

/// Intel NPU / OpenVINO compiled binary blob cache (`%LOCALAPPDATA%\LumaView\npu_cache`).
pub fn npu_cache_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LumaView")
        .join("npu_cache")
}

pub fn load_config() -> AppConfig {
    let path = config_file_path();
    let Ok(content) = fs::read_to_string(&path) else {
        let mut cfg = AppConfig::default();
        cfg.validate_and_normalize();
        return cfg;
    };
    let mut cfg: AppConfig = toml::from_str(&content).unwrap_or_default();
    cfg.validate_and_normalize();
    cfg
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

    #[test]
    fn validate_and_normalize_clamps_corrupt_and_out_of_range_values() {
        let mut cfg = AppConfig {
            window_width: 10,
            window_height: 99_999,
            gallery_thumb_size: 9999,
            slideshow_interval_secs: 0,
            adjustment_jpeg_quality: 5,
            adjustment_subfolder: "../bad:name/..".to_string(),
            recent_folders: (0..12).map(|i| PathBuf::from(format!("C:/dir_{i}"))).collect(),
            ..AppConfig::default()
        };
        cfg.cache.ram_budget_mb = 0;
        cfg.cloud_vision.timeout_secs = 999;

        cfg.validate_and_normalize();

        assert_eq!((cfg.window_width, cfg.window_height), (680, 4320));
        assert_eq!(cfg.gallery_thumb_size, crate::gallery_layout::GALLERY_MAX_SIZE);
        assert_eq!(cfg.slideshow_interval_secs, 1);
        assert_eq!(cfg.adjustment_jpeg_quality, 50);
        assert_eq!(cfg.adjustment_subfolder, "badname");
        assert_eq!(cfg.cache.ram_budget_mb, 512);
        assert_eq!(cfg.cloud_vision.timeout_secs, 120);
        assert_eq!(cfg.recent_folders.len(), 8);
    }
}
