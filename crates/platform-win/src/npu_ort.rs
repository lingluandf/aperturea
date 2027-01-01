//! Zero-dependency native Windows ML / ONNX Runtime + Intel AI Boost NPU (`OpenVINOExecutionProvider`)
//! dynamic inference engine.
//!
//! Architecture highlights:
//! - **Zero binary bloat**: Dynamically discovers Microsoft's system-managed Windows ML
//!   `onnxruntime.dll` (`Microsoft.WindowsAppRuntime.*`) and Intel's official NPU Execution
//!   Provider (`WindowsWorkload.EP.Intel.OpenVINO.Framework.*`) via the standard user-readable
//!   AppModel package registry — no 160 MB OpenVINO DLLs bundled in LumaView!
//! - **Zero viewing overhead**: Completely lazy-loaded; normal photo browsing allocates 0 MB and
//!   never loads OpenVINO/ONNX Runtime.
//! - **Intel NPU static-shape & disk blob caching**: Applies `AddFreeDimensionOverrideByName` for
//!   models with symbolic dims (e.g., `SegFormer-B0`, `FiveK 3DLUT`) and passes OpenVINO
//!   `cache_dir` so compiled NPU 4000 blobs persist on disk (<100ms reload after first compile).
//! - **4-tier graceful fallback**: Intel AI Boost NPU -> GPU -> CPU (ORT) -> caller pure-Rust math.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::PlatformError;

#[derive(Clone, Debug)]
pub struct AiModelSpec {
    pub id: &'static str,
    pub filename: &'static str,
    pub label: &'static str,
    pub approx_mb: f32,
    pub min_bytes: u64,
    pub urls: &'static [&'static str],
}

/// Official open-source (MIT / Apache-2.0) lightweight neural model pack (~26.7 MB total),
/// downloaded on demand to `%APPDATA%\LumaView\models\` with China mirror (`hf-mirror.com`) first.
pub const AI_MODEL_SPECS: &[AiModelSpec] = &[
    AiModelSpec {
        id: "segformer",
        filename: "segformer_b0_fp16.onnx",
        label: "SegFormer-B0 场景语义分割 (150类)",
        approx_mb: 7.9,
        min_bytes: 5_000_000,
        urls: &[
            "https://hf-mirror.com/Xenova/segformer-b0-finetuned-ade-512-512/resolve/main/onnx/model_fp16.onnx",
            "https://huggingface.co/Xenova/segformer-b0-finetuned-ade-512-512/resolve/main/onnx/model_fp16.onnx",
        ],
    },
    AiModelSpec {
        id: "selfie",
        filename: "selfie_multiclass_256.onnx",
        label: "MediaPipe 人脸肤色精修分割",
        approx_mb: 16.5,
        min_bytes: 10_000_000,
        urls: &[
            "https://hf-mirror.com/FreeHugsForRobots/ps-skin-seg/resolve/main/selfie_multiclass_256x256.onnx",
            "https://huggingface.co/FreeHugsForRobots/ps-skin-seg/resolve/main/selfie_multiclass_256x256.onnx",
        ],
    },
    AiModelSpec {
        id: "fivek_cnn",
        filename: "fivek_classifier.onnx",
        label: "FiveK Image-Adaptive-3DLUT 神经校准网络",
        approx_mb: 1.1,
        min_bytes: 500_000,
        urls: &[
            "https://hf-mirror.com/square-zero-labs/image_adaptive_3dlut/resolve/main/image_adaptive_3dlut_classifier_srgb.onnx",
            "https://huggingface.co/square-zero-labs/image_adaptive_3dlut/resolve/main/image_adaptive_3dlut_classifier_srgb.onnx",
        ],
    },
    AiModelSpec {
        id: "fivek_luts",
        filename: "fivek_luts.bin",
        label: "FiveK 3-Basis 33³ 基底查找表",
        approx_mb: 1.3,
        min_bytes: 1_000_000,
        urls: &[
            "https://hf-mirror.com/square-zero-labs/image_adaptive_3dlut/resolve/main/image_adaptive_3dlut_luts_srgb.bin",
            "https://huggingface.co/square-zero-labs/image_adaptive_3dlut/resolve/main/image_adaptive_3dlut_luts_srgb.bin",
        ],
    },
];

/// Optional NPU Pro Studio vision & restoration pack (~199.2 MB total, 100% MIT / Apache-2.0):
/// - Depth Anything V2 Small FP16 (`47.3 MB`): 518×518 3D depth map for立体打光 & 光学虚化
/// - MODNet FP16 (`12.4 MB`): 512×512 hair-level foreground/portrait matting
/// - Retinexformer (`6.5 MB`): ICCV 2023 neural low-light / backlit illumination restoration
/// - NIMA MobileNetV2 (`8.5 MB`): 8-candidate NPU photographic aesthetic judge (3ms/batch!)
/// - DRUNet Color (`124.5 MB`): continuous-sigma tiled full-res RAW/High-ISO AI denoiser
pub const AI_PRO_MODEL_SPECS: &[AiModelSpec] = &[
    AiModelSpec {
        id: "depth_v2",
        filename: "depth_anything_v2_small_fp16.onnx",
        label: "Depth Anything V2 3D 景深网络",
        approx_mb: 47.3,
        min_bytes: 40_000_000,
        urls: &[
            "https://hf-mirror.com/onnx-community/depth-anything-v2-small/resolve/main/onnx/model_fp16.onnx",
            "https://huggingface.co/onnx-community/depth-anything-v2-small/resolve/main/onnx/model_fp16.onnx",
        ],
    },
    AiModelSpec {
        id: "modnet",
        filename: "modnet_fp16.onnx",
        label: "MODNet 发丝级主体抠图",
        approx_mb: 12.4,
        min_bytes: 10_000_000,
        urls: &[
            "https://hf-mirror.com/Xenova/modnet/resolve/main/onnx/model_fp16.onnx",
            "https://huggingface.co/Xenova/modnet/resolve/main/onnx/model_fp16.onnx",
        ],
    },
    AiModelSpec {
        id: "retinexformer",
        filename: "retinexformer.onnx",
        label: "Retinexformer 神经暗光重构",
        approx_mb: 6.5,
        min_bytes: 5_000_000,
        urls: &[
            "https://hf-mirror.com/bihanikeshav/selects-onnx/resolve/main/retinexformer.onnx",
            "https://huggingface.co/bihanikeshav/selects-onnx/resolve/main/retinexformer.onnx",
        ],
    },
    AiModelSpec {
        id: "nima",
        filename: "nima_mobilenetv2.onnx",
        label: "NIMA NPU 审美闭环评判网络",
        approx_mb: 8.5,
        min_bytes: 6_000_000,
        urls: &[
            "https://hf-mirror.com/Hawkynt/photomanager-models/resolve/main/nima-mobilenetv2.onnx",
            "https://huggingface.co/Hawkynt/photomanager-models/resolve/main/nima-mobilenetv2.onnx",
        ],
    },
    AiModelSpec {
        id: "drunet",
        filename: "drunet_color.onnx",
        label: "DRUNet 全分辨率 AI 降噪网络",
        approx_mb: 124.5,
        min_bytes: 100_000_000,
        urls: &[
            "https://hf-mirror.com/synthscript/drunet-color-onnx/resolve/main/drunet_color.onnx",
            "https://huggingface.co/synthscript/drunet-color-onnx/resolve/main/drunet_color.onnx",
        ],
    },
];

#[derive(Clone, Debug, Default)]
pub struct ModelPackStatus {
    pub models_dir: PathBuf,
    pub installed_count: usize,
    pub total_count: usize,
    pub installed_bytes: u64,
    pub has_segformer: bool,
    pub has_selfie: bool,
    pub has_fivek: bool,
    pub pro_installed_count: usize,
    pub pro_total_count: usize,
    pub pro_installed_bytes: u64,
    pub has_depth: bool,
    pub has_modnet: bool,
    pub has_retinexformer: bool,
    pub has_nima: bool,
    pub has_drunet: bool,
}

impl ModelPackStatus {
    pub fn is_complete(&self) -> bool {
        self.installed_count >= self.total_count && self.total_count > 0
    }

    pub fn has_any_neural(&self) -> bool {
        self.has_segformer
            || self.has_selfie
            || self.has_fivek
            || self.has_depth
            || self.has_modnet
            || self.has_retinexformer
            || self.has_nima
    }

    pub fn is_pro_complete(&self) -> bool {
        self.pro_installed_count >= self.pro_total_count && self.pro_total_count > 0
    }

    pub fn has_any_pro(&self) -> bool {
        self.has_depth
            || self.has_modnet
            || self.has_retinexformer
            || self.has_nima
            || self.has_drunet
    }
}

pub fn inspect_model_pack(models_dir: &Path) -> ModelPackStatus {
    let mut installed_count = 0usize;
    let mut installed_bytes = 0u64;
    let check = |spec: &AiModelSpec| -> Option<u64> {
        let meta = std::fs::metadata(models_dir.join(spec.filename)).ok()?;
        (meta.len() >= spec.min_bytes).then_some(meta.len())
    };
    let mut has_seg = false;
    let mut has_selfie = false;
    let mut has_fivek_cnn = false;
    let mut has_fivek_luts = false;

    for spec in AI_MODEL_SPECS {
        if let Some(len) = check(spec) {
            installed_count += 1;
            installed_bytes += len;
            match spec.id {
                "segformer" => has_seg = true,
                "selfie" => has_selfie = true,
                "fivek_cnn" => has_fivek_cnn = true,
                "fivek_luts" => has_fivek_luts = true,
                _ => {}
            }
        }
    }

    let mut pro_installed_count = 0usize;
    let mut pro_installed_bytes = 0u64;
    let mut has_depth = false;
    let mut has_modnet = false;
    let mut has_retinexformer = false;
    let mut has_nima = false;
    let mut has_drunet = false;

    for spec in AI_PRO_MODEL_SPECS {
        if let Some(len) = check(spec) {
            pro_installed_count += 1;
            pro_installed_bytes += len;
            match spec.id {
                "depth_v2" => has_depth = true,
                "modnet" => has_modnet = true,
                "retinexformer" => has_retinexformer = true,
                "nima" => has_nima = true,
                "drunet" => has_drunet = true,
                _ => {}
            }
        }
    }

    ModelPackStatus {
        models_dir: models_dir.to_path_buf(),
        installed_count,
        total_count: AI_MODEL_SPECS.len(),
        installed_bytes,
        has_segformer: has_seg,
        has_selfie,
        has_fivek: has_fivek_cnn && has_fivek_luts,
        pro_installed_count,
        pro_total_count: AI_PRO_MODEL_SPECS.len(),
        pro_installed_bytes,
        has_depth,
        has_modnet,
        has_retinexformer,
        has_nima,
        has_drunet,
    }
}

fn download_spec_list(
    models_dir: &Path,
    specs: &[AiModelSpec],
    done_msg: &str,
    mut on_status: impl FnMut(&str, usize, usize),
) -> Result<ModelPackStatus, PlatformError> {
    std::fs::create_dir_all(models_dir)?;
    let total = specs.len();
    for (idx, spec) in specs.iter().enumerate() {
        let dest = models_dir.join(spec.filename);
        if let Ok(meta) = std::fs::metadata(&dest)
            && meta.len() >= spec.min_bytes
        {
            continue;
        }
        on_status(
            &format!("正在下载 {} ({:.1} MB)...", spec.label, spec.approx_mb),
            idx,
            total,
        );
        let mut last_err = None;
        for &url in spec.urls {
            match crate::http::download_file(url, &dest, 240_000, |_, _| {}) {
                Ok(bytes) if bytes >= spec.min_bytes => {
                    last_err = None;
                    break;
                }
                Ok(bytes) => {
                    let _ = std::fs::remove_file(&dest);
                    last_err = Some(PlatformError::Win32(format!(
                        "{} 文件不完整 ({bytes} B)",
                        spec.filename
                    )));
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        if let Some(err) = last_err {
            return Err(err);
        }
    }
    let status = inspect_model_pack(models_dir);
    on_status(done_msg, total, total);
    Ok(status)
}

/// Downloads any missing files of the Base local AI model pack into `models_dir`.
pub fn download_missing_models(
    models_dir: &Path,
    on_status: impl FnMut(&str, usize, usize),
) -> Result<ModelPackStatus, PlatformError> {
    download_spec_list(
        models_dir,
        AI_MODEL_SPECS,
        "基础本地 AI 感知模型包已全部就绪",
        on_status,
    )
}

/// Downloads any missing files of the NPU Pro Studio model pack (~199.2 MB) into `models_dir`.
pub fn download_missing_pro_models(
    models_dir: &Path,
    on_status: impl FnMut(&str, usize, usize),
) -> Result<ModelPackStatus, PlatformError> {
    download_spec_list(
        models_dir,
        AI_PRO_MODEL_SPECS,
        "NPU Pro 视觉专业包已全部下载完成",
        on_status,
    )
}

/// Pre-compiles & caches static OpenVINO NPU `.blob` binaries on disk for installed Pro models
/// so first real-world Adjust open loads in <500ms instead of waiting for cold compilation.
pub fn warmup_npu_pro_models(
    models_dir: &Path,
    cache_dir: &Path,
    pref: AiHardwarePreference,
    mut on_status: impl FnMut(&str, usize, usize),
) -> usize {
    let pack = inspect_model_pack(models_dir);
    let mut compiled = 0usize;
    let total = [
        pack.has_depth,
        pack.has_modnet,
        pack.has_nima,
        pack.has_retinexformer,
        pack.has_drunet,
    ]
    .into_iter()
    .filter(|present| *present)
    .count()
    .max(1);
    let mut step = 0usize;

    if pack.has_depth {
        on_status(&format!("正在预热 NPU 缓存 ({}/{} · 3D 景深网络)...", step + 1, total), step, total);
        let dummy = vec![0.0f32; 3 * 518 * 518];
        if run_onnx_f32_with_pref(
            cache_dir,
            "depth_v2_518",
            &models_dir.join("depth_anything_v2_small_fp16.onnx"),
            &[("batch_size", 1), ("height", 518), ("width", 518)],
            &dummy,
            &[1, 3, 518, 518],
            pref,
        )
        .is_ok()
        {
            compiled += 1;
        }
    }
    if pack.has_modnet {
        on_status(&format!("正在预热 NPU 缓存 ({}/{} · 发丝级抠图)...", step + 1, total), step, total);
        let dummy = vec![0.0f32; 3 * 512 * 512];
        if run_onnx_f32_with_pref(
            cache_dir,
            "modnet_512",
            &models_dir.join("modnet_fp16.onnx"),
            &[("batch_size", 1), ("height", 512), ("width", 512)],
            &dummy,
            &[1, 3, 512, 512],
            pref,
        )
        .is_ok()
        {
            compiled += 1;
        }
        step += 1;
    }
    if pack.has_nima {
        on_status(&format!("正在预热 NPU 缓存 ({}/{} · 审美闭环评判)...", step + 1, total), step, total);
        let dummy = vec![0.0f32; 8 * 3 * 224 * 224];
        if run_onnx_f32_with_pref(
            cache_dir,
            "nima_b8",
            &models_dir.join("nima_mobilenetv2.onnx"),
            &[("N", 8)],
            &dummy,
            &[8, 3, 224, 224],
            pref,
        )
        .is_ok()
        {
            compiled += 1;
        }
        step += 1;
    }
    if pack.has_retinexformer {
        on_status(&format!("正在预热 GPU FP32 缓存 ({}/{} · 神经暗光重构)...", step + 1, total), step, total);
        let dummy = vec![0.25f32; 3 * 512 * 512];
        if run_onnx_f32_with_pref(
            cache_dir,
            "retinexformer_512",
            &models_dir.join("retinexformer.onnx"),
            &[("batch", 1), ("height", 512), ("width", 512)],
            &dummy,
            &[1, 3, 512, 512],
            pref,
        )
        .is_ok()
        {
            compiled += 1;
        }
        step += 1;
    }
    if pack.has_drunet {
        on_status(&format!("正在预热 NPU 缓存 ({}/{} · 全图 AI 降噪)...", step + 1, total), step, total);
        let dummy = vec![0.25f32; 4 * 512 * 512];
        if run_onnx_f32_with_pref(
            cache_dir,
            "drunet_512",
            &models_dir.join("drunet_color.onnx"),
            &[("b", 1), ("h", 512), ("w", 512)],
            &dummy,
            &[1, 4, 512, 512],
            pref,
        )
        .is_ok()
        {
            compiled += 1;
        }
    }
    on_status("NPU Pro 视觉专业包缓存预热完毕", total, total);
    compiled
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AiHardwarePreference {
    /// Smart cross-vendor auto routing: NPU on AI laptops (low power), DirectML GPU on desktops/NVIDIA/AMD/Intel GPUs, CPU fallback.
    #[default]
    Auto,
    /// Prefer NPU first (Intel AI Boost NPU), then DirectML GPU, then CPU.
    PreferNpu,
    /// Prefer DirectML GPU first (NVIDIA RTX / AMD Radeon / Intel Arc), then NPU, then CPU.
    PreferGpu,
    /// Force ONNX Runtime CPU only.
    CpuOnly,
}

impl AiHardwarePreference {
    fn cache_tag(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PreferNpu => "npu",
            Self::PreferGpu => "gpu",
            Self::CpuOnly => "cpu",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NpuRuntimeProbe {
    pub ort_dll_path: Option<PathBuf>,
    pub openvino_plugin_path: Option<PathBuf>,
    pub runtime_summary: String,
    pub npu_ready: bool,
    pub dml_gpu_ready: bool,
    pub gpu_name: Option<String>,
    pub gpu_adapter_index: i32,
    pub gpu_is_discrete: bool,
    pub gpu_vram_mb: u64,
}

#[derive(Clone, Debug)]
pub struct OnnxTensorOutput {
    pub data: Vec<f32>,
    pub shape: Vec<i64>,
    pub device_label: String,
    pub elapsed_ms: u32,
}

#[cfg(windows)]
#[derive(Clone, Debug)]
struct DxgiGpuInfo {
    adapter_index: i32,
    name: String,
    dedicated_vram_mb: u64,
    is_discrete: bool,
}

/// Fast (<1ms) DXGI hardware GPU discovery that picks the strongest non-software Direct3D 12
/// GPU (so dual-GPU gaming laptops & desktops automatically target NVIDIA RTX / AMD RX / Intel Arc).
#[cfg(windows)]
fn discover_best_d3d12_gpu() -> Option<DxgiGpuInfo> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };

    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut best: Option<DxgiGpuInfo> = None;
    let mut idx = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(idx) } {
        if let Ok(desc) = unsafe { adapter.GetDesc1() } {
            let is_sw = (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0;
            if !is_sw {
                let end = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end])
                    .trim()
                    .to_string();
                let vram_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);
                // Vendor IDs: 0x10DE = NVIDIA, 0x1002 = AMD, 0x8086 = Intel
                let is_discrete = desc.VendorId == 0x10DE
                    || (desc.VendorId == 0x1002 && vram_mb >= 1536)
                    || (desc.VendorId == 0x8086 && vram_mb >= 3072 && !name.contains("130V") && !name.contains("140V"));
                let cand = DxgiGpuInfo {
                    adapter_index: idx as i32,
                    name,
                    dedicated_vram_mb: vram_mb,
                    is_discrete,
                };
                let replace = match &best {
                    None => true,
                    Some(prev) => {
                        (cand.is_discrete && !prev.is_discrete)
                            || (cand.is_discrete == prev.is_discrete
                                && cand.dedicated_vram_mb > prev.dedicated_vram_mb)
                    }
                };
                if replace {
                    best = Some(cand);
                }
            }
        }
        idx += 1;
    }
    best
}

/// Fast zero-memory metadata probe (safe to call from Settings UI without loading OpenVINO/DML!).
#[cfg(windows)]
pub fn probe_npu_runtime() -> NpuRuntimeProbe {
    let (ort, ov) = discover_windows_ml_paths();
    let gpu = discover_best_d3d12_gpu();
    let has_dml = ort.is_some() && gpu.is_some();
    let npu_ready = ort.is_some() && ov.is_some();
    let gpu_label = gpu
        .as_ref()
        .map(|g| {
            if g.dedicated_vram_mb >= 1024 {
                format!("{} ({:.0}GB)", g.name, g.dedicated_vram_mb as f64 / 1024.0)
            } else {
                g.name.clone()
            }
        })
        .unwrap_or_default();

    let summary = match (npu_ready, has_dml) {
        (true, true) => format!("Intel AI Boost NPU + DirectML GPU（{gpu_label} · 免打包）"),
        (true, false) => "Intel AI Boost NPU 运行时已就绪（免打包零体积）".to_string(),
        (false, true) => format!("DirectML GPU 加速已就绪（{gpu_label} · 免打包）"),
        (false, false) => {
            if ort.is_some() {
                "Windows ONNX Runtime CPU 加速已就绪".to_string()
            } else {
                "未检测到系统 ONNX 运行时（将使用内置纯 Rust 引擎）".to_string()
            }
        }
    };

    NpuRuntimeProbe {
        ort_dll_path: ort,
        openvino_plugin_path: ov,
        runtime_summary: summary,
        npu_ready,
        dml_gpu_ready: has_dml,
        gpu_name: gpu.as_ref().map(|g| g.name.clone()),
        gpu_adapter_index: gpu.as_ref().map(|g| g.adapter_index).unwrap_or(0),
        gpu_is_discrete: gpu.as_ref().is_some_and(|g| g.is_discrete),
        gpu_vram_mb: gpu.as_ref().map(|g| g.dedicated_vram_mb).unwrap_or(0),
    }
}

#[cfg(not(windows))]
pub fn probe_npu_runtime() -> NpuRuntimeProbe {
    NpuRuntimeProbe {
        runtime_summary: "当前平台仅支持纯 Rust 引擎".to_string(),
        ..Default::default()
    }
}

#[cfg(windows)]
fn discover_windows_ml_paths() -> (Option<PathBuf>, Option<PathBuf>) {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::PCWSTR;

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let mut ort_18: Option<PathBuf> = None;
    let mut ort_2x: Option<PathBuf> = None;
    let mut ov_plugin: Option<PathBuf> = None;

    // 1. Optional portable runtime alongside exe or under %APPDATA%\LumaView\runtime
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("onnxruntime.dll");
        if p.is_file() {
            ort_18 = Some(p);
        }
        let ovp = dir.join("onnxruntime_providers_openvino_plugin.dll");
        if ovp.is_file() {
            ov_plugin = Some(ovp);
        }
    }

    // 2. Standard non-admin Windows AppModel Package Repository registry
    let subkey_w = to_wide(
        r"SOFTWARE\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages",
    );
    let mut root_key = HKEY::default();
    let open_ok = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut root_key,
        )
        .is_ok()
    };

    if open_ok {
        let mut idx = 0u32;
        let val_name_w = to_wide("PackageRootFolder");
        loop {
            let mut name_buf = [0u16; 260];
            let mut name_len = name_buf.len() as u32;
            let res = unsafe {
                RegEnumKeyExW(
                    root_key,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if res.is_err() {
                break;
            }
            idx += 1;
            let pkg_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let is_x64 = pkg_name.contains("_x64__");
            if !is_x64 {
                continue;
            }
            let is_wasdk_18 = pkg_name.starts_with("Microsoft.WindowsAppRuntime.1.8_");
            let is_wasdk_2 = pkg_name.starts_with("Microsoft.WindowsAppRuntime.2_");
            let is_ov = pkg_name.starts_with("WindowsWorkload.EP.Intel.OpenVINO.Framework.");
            if !is_wasdk_18 && !is_wasdk_2 && !is_ov {
                continue;
            }

            let pkg_w = to_wide(&pkg_name);
            let mut pkg_key = HKEY::default();
            if unsafe {
                RegOpenKeyExW(root_key, PCWSTR(pkg_w.as_ptr()), Some(0), KEY_READ, &mut pkg_key)
                    .is_err()
            } {
                continue;
            }
            let mut path_buf = [0u16; 520];
            let mut path_bytes = (path_buf.len() * 2) as u32;
            let got = unsafe {
                RegGetValueW(
                    pkg_key,
                    PCWSTR::null(),
                    PCWSTR(val_name_w.as_ptr()),
                    RRF_RT_REG_SZ,
                    None,
                    Some(path_buf.as_mut_ptr().cast()),
                    Some(&mut path_bytes),
                )
                .is_ok()
            };
            unsafe {
                let _ = RegCloseKey(pkg_key);
            }
            if !got || path_bytes < 4 {
                continue;
            }
            let chars = (path_bytes as usize / 2).saturating_sub(1);
            let root = PathBuf::from(String::from_utf16_lossy(&path_buf[..chars]));
            if is_wasdk_18 {
                let dll = root.join("onnxruntime.dll");
                if dll.is_file() {
                    ort_18 = Some(dll);
                }
            } else if is_wasdk_2 {
                let dll = root.join("onnxruntime.dll");
                if dll.is_file() {
                    // Prefer the highest version path if multiple 2.x exist
                    if ort_2x.as_ref().is_none_or(|prev| dll > *prev) {
                        ort_2x = Some(dll);
                    }
                }
            } else if is_ov {
                let dll = root
                    .join("ExecutionProvider")
                    .join("onnxruntime_providers_openvino_plugin.dll");
                if dll.is_file() {
                    ov_plugin = Some(dll);
                }
            }
        }
        unsafe {
            let _ = RegCloseKey(root_key);
        }
    }

    // Prefer WindowsAppRuntime 1.8 (matches OpenVINO 1.8 ABI + DirectML), then WindowsAppRuntime 2.x,
    // and finally Windows 11 built-in `System32\onnxruntime.dll` (v1.17+ with DirectML GPU support!).
    let system32_ort = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join("onnxruntime.dll");
    let sys_fallback = system32_ort.is_file().then_some(system32_ort);
    let best_ort = ort_18.or(ort_2x).or(sys_fallback);
    (best_ort, ov_plugin)
}

// ============================================================================
// Raw ONNX Runtime v23 C ABI FFI (verified 100% against official onnxruntime_c_api.h v1.23.2)
// ============================================================================

#[cfg(windows)]
mod ort_ffi {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        AddDllDirectory, GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW, SetDefaultDllDirectories,
    };
    use windows::core::{PCSTR, PCWSTR};

    use super::{
        AiHardwarePreference, DxgiGpuInfo, OnnxTensorOutput, discover_best_d3d12_gpu,
        discover_windows_ml_paths,
    };
    use crate::PlatformError;

    const ORT_API_VERSION_V2: u32 = 23;
    const ORT_API_VERSION_FALLBACK: u32 = 17;
    const ORT_LOGGING_LEVEL_ERROR: i32 = 3;
    const ORT_SEQUENTIAL: i32 = 0;
    const ORT_ENABLE_BASIC: i32 = 1;
    const ORT_ENABLE_ALL: i32 = 99;
    const ORT_ARENA_ALLOCATOR: i32 = 1;
    const ORT_MEM_TYPE_DEFAULT: i32 = 0;
    const ONNX_TENSOR_FLOAT: i32 = 1;
    const ORT_HW_GPU: i32 = 1;
    const ORT_HW_NPU: i32 = 2;

    #[repr(C)]
    struct OrtApiBase {
        get_api: unsafe extern "system" fn(u32) -> *const *const c_void,
        get_version_string: unsafe extern "system" fn() -> *const c_char,
    }

    type FnGetApiBase = unsafe extern "system" fn() -> *const OrtApiBase;
    type FnAppendDml = unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void;

    // Exact verified v17/v23 vtable slots (parsed with 0 unknowns from official onnxruntime_c_api.h)
    const SLOT_GET_ERROR_MESSAGE: usize = 2;
    const SLOT_CREATE_ENV: usize = 3;
    const SLOT_CREATE_SESSION: usize = 7;
    const SLOT_RUN: usize = 9;
    const SLOT_CREATE_SESSION_OPTIONS: usize = 10;
    const SLOT_SET_SESSION_EXECUTION_MODE: usize = 13;
    const SLOT_DISABLE_MEM_PATTERN: usize = 17;
    const SLOT_SET_GRAPH_OPT_LEVEL: usize = 23;
    const SLOT_SET_INTRA_OP_THREADS: usize = 24;
    const SLOT_SESSION_GET_INPUT_NAME: usize = 36;
    const SLOT_SESSION_GET_OUTPUT_NAME: usize = 37;
    const SLOT_CREATE_TENSOR_WITH_DATA: usize = 49;
    const SLOT_GET_TENSOR_MUTABLE_DATA: usize = 51;
    const SLOT_GET_DIMENSIONS_COUNT: usize = 61;
    const SLOT_GET_DIMENSIONS: usize = 62;
    const SLOT_GET_TENSOR_SHAPE_ELEMENT_COUNT: usize = 64;
    const SLOT_GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
    const SLOT_CREATE_CPU_MEMORY_INFO: usize = 69;
    const SLOT_ALLOCATOR_FREE: usize = 76;
    const SLOT_GET_DEFAULT_ALLOCATOR: usize = 78;
    const SLOT_RELEASE_ENV: usize = 92;
    const SLOT_RELEASE_STATUS: usize = 93;
    const SLOT_RELEASE_MEMORY_INFO: usize = 94;
    const SLOT_RELEASE_SESSION: usize = 95;
    const SLOT_RELEASE_VALUE: usize = 96;
    const SLOT_RELEASE_TENSOR_INFO: usize = 99;
    const SLOT_RELEASE_SESSION_OPTIONS: usize = 100;
    const SLOT_ADD_FREE_DIM_OVERRIDE_BY_NAME: usize = 124;
    const SLOT_REGISTER_EP_LIBRARY: usize = 301;
    const SLOT_GET_EP_DEVICES: usize = 303;
    const SLOT_APPEND_EP_V2: usize = 304;
    const SLOT_HW_DEVICE_TYPE: usize = 307;
    const SLOT_HW_DEVICE_VENDOR: usize = 309;
    const SLOT_EP_DEVICE_EP_NAME: usize = 312;
    const SLOT_EP_DEVICE_DEVICE: usize = 316;

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub struct OrtEngine {
        _dll: HMODULE,
        api: *const *const c_void,
        supports_v2_plugins: bool,
        append_dml_fn: Option<FnAppendDml>,
        best_gpu: Option<DxgiGpuInfo>,
        env: *mut c_void,
        mem_info: *mut c_void,
        allocator: *mut c_void,
        pub openvino_registered: bool,
        pub npu_device_ptr: Option<*const c_void>,
        pub gpu_device_ptr: Option<*const c_void>,
        pub discovered_devices: Vec<String>,
        pub cache_dir: PathBuf,
        compile_lock: std::sync::Mutex<()>,
        sessions: std::sync::RwLock<std::collections::HashMap<String, std::sync::Arc<CachedSession>>>,
    }

    struct CachedSession {
        api: *const *const c_void,
        session: *mut c_void,
        input_name: CString,
        output_name: CString,
        device_label: String,
        /// DirectML EP sessions require serialized `SessionRun` per session; OpenVINO NPU/CPU are lock-free.
        serial_run_guard: Option<std::sync::Mutex<()>>,
    }

    // SAFETY: ONNX Runtime `OrtEnv`, `OrtMemoryInfo`, `OrtAllocator`, and `OrtSession` are
    // documented thread-safe for concurrent inference; session compilation is serialized by
    // `compile_lock`, session lookup uses `RwLock`, and DirectML sessions hold `serial_run_guard`.
    unsafe impl Send for CachedSession {}
    unsafe impl Sync for CachedSession {}
    unsafe impl Send for OrtEngine {}
    unsafe impl Sync for OrtEngine {}

    impl Drop for CachedSession {
        fn drop(&mut self) {
            if !self.session.is_null() {
                unsafe {
                    let rel_sess: unsafe extern "system" fn(*mut c_void) =
                        std::mem::transmute(*self.api.add(SLOT_RELEASE_SESSION));
                    rel_sess(self.session);
                }
            }
        }
    }

    impl Drop for OrtEngine {
        fn drop(&mut self) {
            if let Ok(mut map) = self.sessions.write() {
                map.clear();
            }
            unsafe {
                if !self.mem_info.is_null() {
                    let rel_mem: unsafe extern "system" fn(*mut c_void) =
                        std::mem::transmute(*self.api.add(SLOT_RELEASE_MEMORY_INFO));
                    rel_mem(self.mem_info);
                }
                if !self.env.is_null() {
                    let rel_env: unsafe extern "system" fn(*mut c_void) =
                        std::mem::transmute(*self.api.add(SLOT_RELEASE_ENV));
                    rel_env(self.env);
                }
            }
        }
    }

    impl OrtEngine {
        unsafe fn check_status(&self, status: *mut c_void, ctx: &str) -> Result<(), PlatformError> {
            if status.is_null() {
                return Ok(());
            }
            let get_msg: unsafe extern "system" fn(*const c_void) -> *const c_char =
                unsafe { std::mem::transmute(*self.api.add(SLOT_GET_ERROR_MESSAGE)) };
            let rel_status: unsafe extern "system" fn(*mut c_void) =
                unsafe { std::mem::transmute(*self.api.add(SLOT_RELEASE_STATUS)) };
            let msg_ptr = unsafe { get_msg(status) };
            let msg = if msg_ptr.is_null() {
                "unknown ORT error".to_string()
            } else {
                unsafe { CStr::from_ptr(msg_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            unsafe { rel_status(status) };
            Err(PlatformError::Win32(format!("ONNX Runtime {ctx}: {msg}")))
        }

        pub fn initialize(cache_dir: PathBuf) -> Result<Self, PlatformError> {
            let _ = std::fs::create_dir_all(&cache_dir);
            let (ort_path, ov_path) = discover_windows_ml_paths();
            let ort_path = ort_path.ok_or_else(|| {
                PlatformError::Win32("系统未安装 Windows ML onnxruntime.dll".to_string())
            })?;

            // Add both ORT and OpenVINO EP directories to DLL search path so `openvino.dll`,
            // `openvino_intel_npu_plugin.dll`, `openvino_intel_npu_compiler.dll`, and `tbb12.dll`
            // resolve cleanly without LoadLibrary Error 126.
            unsafe {
                let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
                if let Some(ort_dir) = ort_path.parent() {
                    let w = to_wide(&ort_dir.to_string_lossy());
                    let _ = AddDllDirectory(PCWSTR(w.as_ptr()));
                }
                if let Some(ov_dir) = ov_path.as_ref().and_then(|p| p.parent()) {
                    let w = to_wide(&ov_dir.to_string_lossy());
                    let _ = AddDllDirectory(PCWSTR(w.as_ptr()));
                }
            }

            let ort_w = to_wide(&ort_path.to_string_lossy());
            let dll = unsafe {
                LoadLibraryExW(PCWSTR(ort_w.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
            }
            .map_err(|e| PlatformError::Win32(format!("加载 onnxruntime.dll 失败: {e}")))?;

            let proc = unsafe { GetProcAddress(dll, PCSTR(c"OrtGetApiBase".as_ptr().cast())) }
                .ok_or_else(|| PlatformError::Win32("onnxruntime.dll 缺少 OrtGetApiBase".into()))?;
            let get_api_base: FnGetApiBase = unsafe { std::mem::transmute(proc) };
            let api_base = unsafe { get_api_base() };
            if api_base.is_null() {
                return Err(PlatformError::Win32("OrtGetApiBase 返回空指针".into()));
            }
            let api_v2 = unsafe { ((*api_base).get_api)(ORT_API_VERSION_V2) };
            let (api, supports_v2_plugins) = if !api_v2.is_null() {
                (api_v2, true)
            } else {
                let api_v17 = unsafe { ((*api_base).get_api)(ORT_API_VERSION_FALLBACK) };
                if api_v17.is_null() {
                    return Err(PlatformError::Win32(
                        "onnxruntime.dll 版本低于 v1.17".into(),
                    ));
                }
                (api_v17, false)
            };

            let append_dml_fn: Option<FnAppendDml> = unsafe {
                GetProcAddress(
                    dll,
                    PCSTR(c"OrtSessionOptionsAppendExecutionProvider_DML".as_ptr().cast()),
                )
                .map(|p| std::mem::transmute(p))
            };
            let best_gpu = discover_best_d3d12_gpu();

            let mut engine = Self {
                _dll: dll,
                api,
                supports_v2_plugins,
                append_dml_fn,
                best_gpu,
                env: std::ptr::null_mut(),
                mem_info: std::ptr::null_mut(),
                allocator: std::ptr::null_mut(),
                openvino_registered: false,
                npu_device_ptr: None,
                gpu_device_ptr: None,
                discovered_devices: Vec::new(),
                cache_dir,
                compile_lock: std::sync::Mutex::new(()),
                sessions: std::sync::RwLock::new(std::collections::HashMap::new()),
            };

            if engine.append_dml_fn.is_some()
                && let Some(gpu) = &engine.best_gpu
            {
                engine.discovered_devices.push(format!(
                    "DmlExecutionProvider:{}:GPU(adapter={})",
                    gpu.name, gpu.adapter_index
                ));
            }

            // CreateEnv
            unsafe {
                let create_env: unsafe extern "system" fn(
                    i32,
                    *const c_char,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_CREATE_ENV));
                let st = create_env(
                    ORT_LOGGING_LEVEL_ERROR,
                    c"LumaViewAI".as_ptr(),
                    &mut engine.env,
                );
                engine.check_status(st, "CreateEnv")?;

                let create_mem: unsafe extern "system" fn(
                    i32,
                    i32,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_CREATE_CPU_MEMORY_INFO));
                let st = create_mem(
                    ORT_ARENA_ALLOCATOR,
                    ORT_MEM_TYPE_DEFAULT,
                    &mut engine.mem_info,
                );
                engine.check_status(st, "CreateCpuMemoryInfo")?;

                let get_alloc: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                    std::mem::transmute(*api.add(SLOT_GET_DEFAULT_ALLOCATOR));
                let st = get_alloc(&mut engine.allocator);
                engine.check_status(st, "GetAllocatorWithDefaultOptions")?;
            }

            // Register Intel OpenVINO Plugin Execution Provider if ORT v23+ and installed on system!
            if engine.supports_v2_plugins
                && let Some(ov_dll) = ov_path
            {
                let ov_w = to_wide(&ov_dll.to_string_lossy());
                unsafe {
                    let reg_ep: unsafe extern "system" fn(
                        *mut c_void,
                        *const c_char,
                        *const u16,
                    ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_REGISTER_EP_LIBRARY));
                    let st = reg_ep(
                        engine.env,
                        c"OpenVINOExecutionProvider".as_ptr(),
                        ov_w.as_ptr(),
                    );
                    if engine.check_status(st, "RegisterOpenVINO").is_ok() {
                        engine.openvino_registered = true;
                        engine.enumerate_ep_devices();
                    }
                }
            }

            Ok(engine)
        }

        unsafe fn enumerate_ep_devices(&mut self) {
            let get_devs: unsafe extern "system" fn(
                *const c_void,
                *mut *const *const c_void,
                *mut usize,
            ) -> *mut c_void = unsafe { std::mem::transmute(*self.api.add(SLOT_GET_EP_DEVICES)) };
            let ep_name_fn: unsafe extern "system" fn(*const c_void) -> *const c_char =
                unsafe { std::mem::transmute(*self.api.add(SLOT_EP_DEVICE_EP_NAME)) };
            let ep_dev_fn: unsafe extern "system" fn(*const c_void) -> *const c_void =
                unsafe { std::mem::transmute(*self.api.add(SLOT_EP_DEVICE_DEVICE)) };
            let hw_type_fn: unsafe extern "system" fn(*const c_void) -> i32 =
                unsafe { std::mem::transmute(*self.api.add(SLOT_HW_DEVICE_TYPE)) };
            let hw_vendor_fn: unsafe extern "system" fn(*const c_void) -> *const c_char =
                unsafe { std::mem::transmute(*self.api.add(SLOT_HW_DEVICE_VENDOR)) };

            let mut dev_list: *const *const c_void = std::ptr::null();
            let mut count: usize = 0;
            let st = unsafe { get_devs(self.env, &mut dev_list, &mut count) };
            if unsafe { self.check_status(st, "GetEpDevices") }.is_err() || dev_list.is_null() {
                return;
            }
            for i in 0..count {
                let ep_dev = unsafe { *dev_list.add(i) };
                if ep_dev.is_null() {
                    continue;
                }
                let ep_name_ptr = unsafe { ep_name_fn(ep_dev) };
                let ep_name = if ep_name_ptr.is_null() {
                    ""
                } else {
                    unsafe { CStr::from_ptr(ep_name_ptr) }.to_str().unwrap_or("")
                };
                let hw_dev = unsafe { ep_dev_fn(ep_dev) };
                if hw_dev.is_null() {
                    continue;
                }
                let hw_type = unsafe { hw_type_fn(hw_dev) };
                let vendor_ptr = unsafe { hw_vendor_fn(hw_dev) };
                let vendor = if vendor_ptr.is_null() {
                    "Unknown"
                } else {
                    unsafe { CStr::from_ptr(vendor_ptr) }.to_str().unwrap_or("Unknown")
                };
                let kind = match hw_type {
                    ORT_HW_NPU => "NPU",
                    ORT_HW_GPU => "GPU",
                    _ => "CPU",
                };
                self.discovered_devices
                    .push(format!("{ep_name}:{vendor}:{kind}"));

                if ep_name == "OpenVINOExecutionProvider" {
                    if hw_type == ORT_HW_NPU && self.npu_device_ptr.is_none() {
                        self.npu_device_ptr = Some(ep_dev);
                    } else if hw_type == ORT_HW_GPU && self.gpu_device_ptr.is_none() {
                        self.gpu_device_ptr = Some(ep_dev);
                    }
                }
            }
        }

        fn create_session_directml(
            &self,
            model_path: &Path,
            free_dims: &[(&str, i64)],
            adapter_index: i32,
            label: &str,
        ) -> Result<CachedSession, PlatformError> {
            let append_dml = self.append_dml_fn.ok_or_else(|| {
                PlatformError::Win32("onnxruntime.dll 未导出 DirectML EP".into())
            })?;
            unsafe {
                let create_opts: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_CREATE_SESSION_OPTIONS));
                let rel_opts: unsafe extern "system" fn(*mut c_void) =
                    std::mem::transmute(*self.api.add(SLOT_RELEASE_SESSION_OPTIONS));
                let set_exec_mode: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SET_SESSION_EXECUTION_MODE));
                let disable_mem_pat: unsafe extern "system" fn(*mut c_void) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_DISABLE_MEM_PATTERN));
                let set_opt_level: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SET_GRAPH_OPT_LEVEL));
                let add_dim: unsafe extern "system" fn(
                    *mut c_void,
                    *const c_char,
                    i64,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_ADD_FREE_DIM_OVERRIDE_BY_NAME));
                let create_sess: unsafe extern "system" fn(
                    *const c_void,
                    *const u16,
                    *const c_void,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_CREATE_SESSION));

                let mut opts: *mut c_void = std::ptr::null_mut();
                self.check_status(create_opts(&mut opts), "CreateSessionOptions")?;

                struct OptsGuard {
                    ptr: *mut c_void,
                    rel: unsafe extern "system" fn(*mut c_void),
                }
                impl Drop for OptsGuard {
                    fn drop(&mut self) {
                        if !self.ptr.is_null() {
                            unsafe { (self.rel)(self.ptr) };
                        }
                    }
                }
                let _guard = OptsGuard {
                    ptr: opts,
                    rel: rel_opts,
                };

                // Official Microsoft DirectML requirements: sequential execution + disabled memory pattern
                self.check_status(
                    set_exec_mode(opts, ORT_SEQUENTIAL),
                    "SetSessionExecutionMode(SEQUENTIAL)",
                )?;
                self.check_status(disable_mem_pat(opts), "DisableMemPattern")?;
                self.check_status(set_opt_level(opts, ORT_ENABLE_ALL), "SetGraphOptLevel")?;
                for &(name, val) in free_dims {
                    let cname = CString::new(name)
                        .map_err(|_| PlatformError::Win32("无效维度名称".into()))?;
                    self.check_status(
                        add_dim(opts, cname.as_ptr(), val),
                        "AddFreeDimensionOverrideByName",
                    )?;
                }
                self.check_status(
                    append_dml(opts, adapter_index),
                    "AppendExecutionProvider_DML",
                )?;

                let path_w = to_wide(&model_path.to_string_lossy());
                let mut session: *mut c_void = std::ptr::null_mut();
                self.check_status(
                    create_sess(self.env, path_w.as_ptr(), opts, &mut session),
                    "CreateSession(DirectML)",
                )?;

                let get_in: unsafe extern "system" fn(
                    *const c_void,
                    usize,
                    *mut c_void,
                    *mut *mut c_char,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_SESSION_GET_INPUT_NAME));
                let get_out: unsafe extern "system" fn(
                    *const c_void,
                    usize,
                    *mut c_void,
                    *mut *mut c_char,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SESSION_GET_OUTPUT_NAME));
                let alloc_free: unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_ALLOCATOR_FREE));

                let mut in_ptr: *mut c_char = std::ptr::null_mut();
                self.check_status(
                    get_in(session, 0, self.allocator, &mut in_ptr),
                    "SessionGetInputName",
                )?;
                let input_name = CStr::from_ptr(in_ptr).to_owned();
                let _ = self.check_status(alloc_free(self.allocator, in_ptr.cast()), "AllocatorFree");

                let mut out_ptr: *mut c_char = std::ptr::null_mut();
                self.check_status(
                    get_out(session, 0, self.allocator, &mut out_ptr),
                    "SessionGetOutputName",
                )?;
                let output_name = CStr::from_ptr(out_ptr).to_owned();
                let _ =
                    self.check_status(alloc_free(self.allocator, out_ptr.cast()), "AllocatorFree");

                Ok(CachedSession {
                    api: self.api,
                    session,
                    input_name,
                    output_name,
                    device_label: label.to_string(),
                    serial_run_guard: Some(std::sync::Mutex::new(())),
                })
            }
        }

        fn create_session_on_device(
            &self,
            model_path: &Path,
            free_dims: &[(&str, i64)],
            ep_device: Option<(*const c_void, &str)>,
        ) -> Result<CachedSession, PlatformError> {
            unsafe {
                let create_opts: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_CREATE_SESSION_OPTIONS));
                let rel_opts: unsafe extern "system" fn(*mut c_void) =
                    std::mem::transmute(*self.api.add(SLOT_RELEASE_SESSION_OPTIONS));
                let set_opt_level: unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SET_GRAPH_OPT_LEVEL));
                let set_threads: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SET_INTRA_OP_THREADS));
                let add_dim: unsafe extern "system" fn(
                    *mut c_void,
                    *const c_char,
                    i64,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_ADD_FREE_DIM_OVERRIDE_BY_NAME));
                let append_ep_v2: unsafe extern "system" fn(
                    *mut c_void,
                    *mut c_void,
                    *const *const c_void,
                    usize,
                    *const *const c_char,
                    *const *const c_char,
                    usize,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_APPEND_EP_V2));
                let create_sess: unsafe extern "system" fn(
                    *const c_void,
                    *const u16,
                    *const c_void,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_CREATE_SESSION));

                let mut opts: *mut c_void = std::ptr::null_mut();
                self.check_status(create_opts(&mut opts), "CreateSessionOptions")?;

                struct OptsGuard {
                    ptr: *mut c_void,
                    rel: unsafe extern "system" fn(*mut c_void),
                }
                impl Drop for OptsGuard {
                    fn drop(&mut self) {
                        if !self.ptr.is_null() {
                            unsafe { (self.rel)(self.ptr) };
                        }
                    }
                }
                let _guard = OptsGuard {
                    ptr: opts,
                    rel: rel_opts,
                };

                // CPU fallback uses ORT_ENABLE_BASIC to avoid ORT 1.23 SimplifiedLayerNormFusion
                // crashes on FP16 Transformer models (SegFormer-B0 / Depth Anything V2).
                let opt_level = if ep_device.is_some() {
                    ORT_ENABLE_ALL
                } else {
                    ORT_ENABLE_BASIC
                };
                self.check_status(set_opt_level(opts, opt_level), "SetGraphOptLevel")?;
                self.check_status(set_threads(opts, 4), "SetIntraOpNumThreads")?;

                // Enforce 100% static shapes so Intel NPU compiler accepts the graph!
                for &(name, val) in free_dims {
                    let cname = CString::new(name)
                        .map_err(|_| PlatformError::Win32("无效维度名称".into()))?;
                    self.check_status(
                        add_dim(opts, cname.as_ptr(), val),
                        "AddFreeDimensionOverrideByName",
                    )?;
                }

                let device_label = if let Some((ep_dev, label)) = ep_device {
                    let cache_raw = self.cache_dir.to_string_lossy().replace('\\', "/");
                    let cache_str = CString::new(cache_raw.as_str())
                        .unwrap_or_else(|_| CString::new("").unwrap());
                    let load_cfg_json = format!(
                        r#"{{"NPU":{{"CACHE_DIR":"{}","PERFORMANCE_HINT":"LATENCY"}},"GPU":{{"CACHE_DIR":"{}","PERFORMANCE_HINT":"LATENCY"}}}}"#,
                        cache_raw, cache_raw
                    );
                    let load_cfg_cstr = CString::new(load_cfg_json)
                        .unwrap_or_else(|_| CString::new("{}").unwrap());
                    let keys = [
                        c"cache_dir".as_ptr(),
                        c"precision".as_ptr(),
                        c"load_config".as_ptr(),
                    ];
                    let vals = [
                        cache_str.as_ptr(),
                        c"FP16".as_ptr(),
                        load_cfg_cstr.as_ptr(),
                    ];
                    let devs = [ep_dev];
                    self.check_status(
                        append_ep_v2(
                            opts,
                            self.env,
                            devs.as_ptr(),
                            1,
                            keys.as_ptr(),
                            vals.as_ptr(),
                            keys.len(),
                        ),
                        "AppendOpenVINO_V2",
                    )?;
                    label.to_string()
                } else {
                    "ONNX Runtime CPU".to_string()
                };

                let path_w = to_wide(&model_path.to_string_lossy());
                let mut session: *mut c_void = std::ptr::null_mut();
                self.check_status(
                    create_sess(self.env, path_w.as_ptr(), opts, &mut session),
                    "CreateSession",
                )?;

                // Query exact first input and output names from compiled session
                let get_in: unsafe extern "system" fn(
                    *const c_void,
                    usize,
                    *mut c_void,
                    *mut *mut c_char,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_SESSION_GET_INPUT_NAME));
                let get_out: unsafe extern "system" fn(
                    *const c_void,
                    usize,
                    *mut c_void,
                    *mut *mut c_char,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SESSION_GET_OUTPUT_NAME));
                let alloc_free: unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_ALLOCATOR_FREE));

                let mut in_ptr: *mut c_char = std::ptr::null_mut();
                self.check_status(
                    get_in(session, 0, self.allocator, &mut in_ptr),
                    "SessionGetInputName",
                )?;
                let input_name = CStr::from_ptr(in_ptr).to_owned();
                let _ = self.check_status(alloc_free(self.allocator, in_ptr.cast()), "AllocatorFree");

                let mut out_ptr: *mut c_char = std::ptr::null_mut();
                self.check_status(
                    get_out(session, 0, self.allocator, &mut out_ptr),
                    "SessionGetOutputName",
                )?;
                let output_name = CStr::from_ptr(out_ptr).to_owned();
                let _ =
                    self.check_status(alloc_free(self.allocator, out_ptr.cast()), "AllocatorFree");

                Ok(CachedSession {
                    api: self.api,
                    session,
                    input_name,
                    output_name,
                    device_label,
                    serial_run_guard: None,
                })
            }
        }

        pub fn run_f32_model(
            &self,
            model_key: &str,
            model_path: &Path,
            free_dims: &[(&str, i64)],
            input_data: &[f32],
            input_shape: &[i64],
            pref: AiHardwarePreference,
        ) -> Result<OnnxTensorOutput, PlatformError> {
            // Retinexformer's IG-MSA Transformer attention overflows OpenVINO FP16 (`>65504`,
            // producing negative garbage / NaN on Intel NPU FP16 MACs). Force true hardware FP32
            // (`DirectML GPU -> CPU`) so illumination gain is always 100% exact and blackout-free!
            let requires_fp32 = model_key.starts_with("retinexformer");
            // Bind the in-memory session to the actual model file. Replacing a model while the
            // app is running must not silently reuse a session compiled from the old bytes.
            let model_revision = std::fs::metadata(model_path)
                .ok()
                .map(|meta| {
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or_default();
                    format!("{}:{modified}:{}", meta.len(), model_path.display())
                })
                .unwrap_or_else(|| model_path.display().to_string());
            let cache_key = if requires_fp32 {
                format!("{model_key}::fp32::{}::{model_revision}", pref.cache_tag())
            } else {
                format!("{model_key}::{}::{model_revision}", pref.cache_tag())
            };
            let sess = if let Some(existing) = self
                .sessions
                .read()
                .ok()
                .and_then(|map| map.get(&cache_key).cloned())
            {
                existing
            } else {
                let _compile_guard = self
                    .compile_lock
                    .lock()
                    .map_err(|_| PlatformError::Win32("ONNX 会话编译锁损坏".into()))?;
                if let Some(existing) = self
                    .sessions
                    .read()
                    .ok()
                    .and_then(|map| map.get(&cache_key).cloned())
                {
                    existing
                } else {
                    let dml_info = self.append_dml_fn.and(self.best_gpu.as_ref()).map(|g| {
                        let short = if g.name.len() > 28 {
                            "DirectML GPU".to_string()
                        } else {
                            format!("DirectML · {}", g.name)
                        };
                        (g.adapter_index, short, g.is_discrete)
                    });

                    enum Candidate {
                        Npu,
                        DmlGpu(i32, String),
                        OvGpu,
                        Cpu,
                    }
                    let mut order: Vec<Candidate> = Vec::with_capacity(4);
                    if requires_fp32 {
                        if pref != AiHardwarePreference::CpuOnly
                            && let Some((idx, lbl, _)) = &dml_info
                        {
                            order.push(Candidate::DmlGpu(*idx, lbl.clone()));
                        }
                        order.push(Candidate::Cpu);
                    } else {
                        match pref {
                            AiHardwarePreference::CpuOnly => {
                                order.push(Candidate::Cpu);
                            }
                            AiHardwarePreference::PreferGpu => {
                                if let Some((idx, lbl, _)) = &dml_info {
                                    order.push(Candidate::DmlGpu(*idx, lbl.clone()));
                                }
                                if self.gpu_device_ptr.is_some() {
                                    order.push(Candidate::OvGpu);
                                }
                                if self.npu_device_ptr.is_some() {
                                    order.push(Candidate::Npu);
                                }
                                order.push(Candidate::Cpu);
                            }
                            AiHardwarePreference::PreferNpu => {
                                if self.npu_device_ptr.is_some() {
                                    order.push(Candidate::Npu);
                                }
                                if let Some((idx, lbl, _)) = &dml_info {
                                    order.push(Candidate::DmlGpu(*idx, lbl.clone()));
                                }
                                if self.gpu_device_ptr.is_some() {
                                    order.push(Candidate::OvGpu);
                                }
                                order.push(Candidate::Cpu);
                            }
                            AiHardwarePreference::Auto => {
                                let has_strong_dgpu =
                                    dml_info.as_ref().is_some_and(|(_, _, disc)| *disc);
                                if has_strong_dgpu && self.npu_device_ptr.is_none() {
                                    if let Some((idx, lbl, _)) = &dml_info {
                                        order.push(Candidate::DmlGpu(*idx, lbl.clone()));
                                    }
                                } else {
                                    if self.npu_device_ptr.is_some() {
                                        order.push(Candidate::Npu);
                                    }
                                    if let Some((idx, lbl, _)) = &dml_info {
                                        order.push(Candidate::DmlGpu(*idx, lbl.clone()));
                                    }
                                }
                                if self.gpu_device_ptr.is_some() {
                                    order.push(Candidate::OvGpu);
                                }
                                order.push(Candidate::Cpu);
                            }
                        }
                    }

                    let mut compiled = None;
                    let mut last_err = None;
                    for cand in order {
                        let attempt = match cand {
                            Candidate::Npu => self.npu_device_ptr.map(|npu| {
                                self.create_session_on_device(
                                    model_path,
                                    free_dims,
                                    Some((npu, "Intel AI Boost NPU")),
                                )
                            }),
                            Candidate::DmlGpu(idx, lbl) => Some(self.create_session_directml(
                                model_path,
                                free_dims,
                                idx,
                                &lbl,
                            )),
                            Candidate::OvGpu => self.gpu_device_ptr.map(|gpu| {
                                self.create_session_on_device(
                                    model_path,
                                    free_dims,
                                    Some((gpu, "Intel Arc GPU (OpenVINO)")),
                                )
                            }),
                            Candidate::Cpu => {
                                Some(self.create_session_on_device(model_path, free_dims, None))
                            }
                        };
                        if let Some(res) = attempt {
                            match res {
                                Ok(s) => {
                                    compiled = Some(s);
                                    break;
                                }
                                Err(e) => {
                                    log::warn!("ONNX {model_key} 加速器初始化回退: {e}");
                                    last_err = Some(e);
                                }
                            }
                        }
                    }
                    let session = match compiled {
                        Some(s) => std::sync::Arc::new(s),
                        None => {
                            return Err(last_err.unwrap_or_else(|| {
                                PlatformError::Win32("无法创建 ONNX Runtime 推理会话".into())
                            }));
                        }
                    };
                    if let Ok(mut map) = self.sessions.write() {
                        map.insert(cache_key.clone(), std::sync::Arc::clone(&session));
                    }
                    session
                }
            };

            let _dml_guard = sess
                .serial_run_guard
                .as_ref()
                .map(|m| m.lock().map_err(|_| PlatformError::Win32("DML 锁损坏".into())))
                .transpose()?;
            let t0 = Instant::now();

            unsafe {
                let create_tensor: unsafe extern "system" fn(
                    *const c_void,
                    *mut c_void,
                    usize,
                    *const i64,
                    usize,
                    i32,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_CREATE_TENSOR_WITH_DATA));
                let run_fn: unsafe extern "system" fn(
                    *mut c_void,
                    *const c_void,
                    *const *const c_char,
                    *const *const c_void,
                    usize,
                    *const *const c_char,
                    usize,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_RUN));
                let rel_val: unsafe extern "system" fn(*mut c_void) =
                    std::mem::transmute(*self.api.add(SLOT_RELEASE_VALUE));
                let get_data: unsafe extern "system" fn(
                    *mut c_void,
                    *mut *mut c_void,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_GET_TENSOR_MUTABLE_DATA));
                let get_info: unsafe extern "system" fn(
                    *const c_void,
                    *mut *mut c_void,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_GET_TENSOR_TYPE_AND_SHAPE));
                let get_ndims: unsafe extern "system" fn(
                    *const c_void,
                    *mut usize,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_GET_DIMENSIONS_COUNT));
                let get_dims: unsafe extern "system" fn(
                    *const c_void,
                    *mut i64,
                    usize,
                ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_GET_DIMENSIONS));
                let get_count: unsafe extern "system" fn(
                    *const c_void,
                    *mut usize,
                ) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_GET_TENSOR_SHAPE_ELEMENT_COUNT));
                let rel_info: unsafe extern "system" fn(*mut c_void) =
                    std::mem::transmute(*self.api.add(SLOT_RELEASE_TENSOR_INFO));

                struct ValGuard {
                    ptr: *mut c_void,
                    rel: unsafe extern "system" fn(*mut c_void),
                }
                impl Drop for ValGuard {
                    fn drop(&mut self) {
                        if !self.ptr.is_null() {
                            unsafe { (self.rel)(self.ptr) };
                        }
                    }
                }

                let mut in_val: *mut c_void = std::ptr::null_mut();
                self.check_status(
                    create_tensor(
                        self.mem_info,
                        input_data.as_ptr() as *mut c_void,
                        std::mem::size_of_val(input_data),
                        input_shape.as_ptr(),
                        input_shape.len(),
                        ONNX_TENSOR_FLOAT,
                        &mut in_val,
                    ),
                    "CreateInputTensor",
                )?;
                let _in_guard = ValGuard {
                    ptr: in_val,
                    rel: rel_val,
                };

                let in_names = [sess.input_name.as_ptr()];
                let in_vals = [in_val as *const c_void];
                let out_names = [sess.output_name.as_ptr()];
                let mut out_val: *mut c_void = std::ptr::null_mut();

                self.check_status(
                    run_fn(
                        sess.session,
                        std::ptr::null(),
                        in_names.as_ptr(),
                        in_vals.as_ptr(),
                        1,
                        out_names.as_ptr(),
                        1,
                        &mut out_val,
                    ),
                    "SessionRun",
                )?;
                let _out_guard = ValGuard {
                    ptr: out_val,
                    rel: rel_val,
                };

                let mut info: *mut c_void = std::ptr::null_mut();
                self.check_status(get_info(out_val, &mut info), "GetTensorTypeAndShape")?;
                let mut ndims = 0usize;
                let mut elem_count = 0usize;
                let st1 = get_ndims(info, &mut ndims);
                let mut shape = vec![0i64; ndims];
                let st2 = if st1.is_null() {
                    get_dims(info, shape.as_mut_ptr(), ndims)
                } else {
                    std::ptr::null_mut()
                };
                let st3 = if st1.is_null() && st2.is_null() {
                    get_count(info, &mut elem_count)
                } else {
                    std::ptr::null_mut()
                };
                rel_info(info);
                self.check_status(st1, "GetDimensionsCount")?;
                self.check_status(st2, "GetDimensions")?;
                self.check_status(st3, "GetTensorShapeElementCount")?;

                let mut raw_ptr: *mut c_void = std::ptr::null_mut();
                self.check_status(get_data(out_val, &mut raw_ptr), "GetTensorMutableData")?;
                let slice = std::slice::from_raw_parts(raw_ptr as *const f32, elem_count);
                let data = slice.to_vec();
                let elapsed_ms = t0.elapsed().as_millis().min(u32::MAX as u128) as u32;

                Ok(OnnxTensorOutput {
                    data,
                    shape,
                    device_label: sess.device_label.clone(),
                    elapsed_ms,
                })
            }
        }
    }
}

/// Process-global lazy singleton for ONNX Runtime + Intel AI Boost NPU + DirectML GPU.
/// Lock-free on warm inference (`RwLock` session lookup; zero global mutex contention!).
#[cfg(windows)]
fn shared_engine(cache_dir: &Path) -> Result<&'static Arc<ort_ffi::OrtEngine>, PlatformError> {
    static ENGINE: OnceLock<Result<Arc<ort_ffi::OrtEngine>, String>> = OnceLock::new();
    let res = ENGINE.get_or_init(|| {
        ort_ffi::OrtEngine::initialize(cache_dir.to_path_buf())
            .map(Arc::new)
            .map_err(|e| e.to_string())
    });
    match res {
        Ok(engine) => Ok(engine),
        Err(msg) => Err(PlatformError::Win32(msg.clone())),
    }
}

/// Runs a single float32 ONNX model lazily with explicit cross-vendor hardware preference
/// (`Auto` / `PreferNpu` / `PreferGpu` DirectML NVIDIA/AMD/Intel / `CpuOnly`).
#[cfg(windows)]
pub fn run_onnx_f32_with_pref(
    cache_dir: &Path,
    model_key: &str,
    model_path: &Path,
    free_dims: &[(&str, i64)],
    input_data: &[f32],
    input_shape: &[i64],
    pref: AiHardwarePreference,
) -> Result<OnnxTensorOutput, PlatformError> {
    let engine = shared_engine(cache_dir)?;
    engine.run_f32_model(model_key, model_path, free_dims, input_data, input_shape, pref)
}

#[cfg(not(windows))]
pub fn run_onnx_f32_with_pref(
    _cache_dir: &Path,
    _model_key: &str,
    _model_path: &Path,
    _free_dims: &[(&str, i64)],
    _input_data: &[f32],
    _input_shape: &[i64],
    _pref: AiHardwarePreference,
) -> Result<OnnxTensorOutput, PlatformError> {
    Err(PlatformError::Win32("当前平台不支持 Windows ML NPU/GPU 推理".into()))
}

/// Runs a single float32 ONNX model lazily on **Intel AI Boost NPU** or **DirectML GPU**
/// (backward-compatible wrapper over `run_onnx_f32_with_pref`).
pub fn run_onnx_f32_lazy(
    cache_dir: &Path,
    model_key: &str,
    model_path: &Path,
    free_dims: &[(&str, i64)],
    input_data: &[f32],
    input_shape: &[i64],
    prefer_npu: bool,
) -> Result<OnnxTensorOutput, PlatformError> {
    let pref = if prefer_npu {
        AiHardwarePreference::Auto
    } else {
        AiHardwarePreference::CpuOnly
    };
    run_onnx_f32_with_pref(cache_dir, model_key, model_path, free_dims, input_data, input_shape, pref)
}

/// Lists hardware Execution Provider devices discovered once the lazy engine is initialized.
#[cfg(windows)]
pub fn list_initialized_ep_devices(cache_dir: &Path) -> Result<Vec<String>, PlatformError> {
    let engine = shared_engine(cache_dir)?;
    Ok(engine.discovered_devices.clone())
}

#[cfg(not(windows))]
pub fn list_initialized_ep_devices(_cache_dir: &Path) -> Result<Vec<String>, PlatformError> {
    Ok(Vec::new())
}

/// Helper map of expected model paths inside `models_dir` (Base + Pro).
pub fn model_file_paths(models_dir: &Path) -> HashMap<&'static str, PathBuf> {
    AI_MODEL_SPECS
        .iter()
        .chain(AI_PRO_MODEL_SPECS.iter())
        .map(|s| (s.id, models_dir.join(s.filename)))
        .collect()
}
