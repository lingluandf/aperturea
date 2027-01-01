# Codex 开发任务书：LumaView 调色功能集成（UI / 缓存 / 导出）

> 给 Codex：请先阅读 [README.md](./README.md) 与 [docs/architecture.md](../architecture.md)。
> **引擎层 `crates/adjust`（crate 名 `lumaview-adjust`）由 Antigravity 实现并负责维护，请勿修改 `crates/adjust/**`。**
> 若你开始时 `crates/adjust` 尚未提交完毕，可严格按照下方「冻结接口契约」开发；Antigravity 完成后接口将 100% 与本文一致。

---

## 一、已冻结的 `lumaview-adjust` 公共接口契约

`crates/cache/Cargo.toml` 和 `crates/ui/Cargo.toml` 可直接添加依赖：
```toml
lumaview-adjust = { workspace = true }
```
（`scripts/check-layers.ps1` 已放行 `lumaview-cache -> lumaview-adjust` 与 `lumaview-ui -> lumaview-adjust`。）

```rust
// crates/adjust/src/lib.rs 导出 API

pub const PARAMS_VERSION: u16 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdjustmentParams {
    pub version: u16,
    pub temperature: f32,       // -100.0 ..= 100.0
    pub tint: f32,              // -100.0 ..= 100.0
    pub exposure: f32,          //   -4.0 ..= 4.0 (EV)
    pub contrast: f32,          // -100.0 ..= 100.0
    pub highlights: f32,        // -100.0 ..= 100.0
    pub shadows: f32,           // -100.0 ..= 100.0
    pub whites: f32,            // -100.0 ..= 100.0
    pub blacks: f32,            // -100.0 ..= 100.0
    pub clarity: f32,           // -100.0 ..= 100.0
    pub dehaze: f32,            // -100.0 ..= 100.0
    pub vibrance: f32,          // -100.0 ..= 100.0
    pub saturation: f32,        // -100.0 ..= 100.0
    pub local_tone_fusion: f32, //    0.0 ..= 1.0 (Mertens 多尺度 HDR 融合，默认 0.0)
}

impl AdjustmentParams {
    pub fn clamped(&self) -> Self;
    pub fn is_identity(&self) -> bool;
    pub fn has_global_ops(&self) -> bool;
    pub fn has_local_ops(&self) -> bool;
    pub fn fingerprint(&self) -> AdjustmentFingerprint;
    pub fn reset(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AdjustmentFingerprint(pub [u8; 32]);

impl AdjustmentFingerprint {
    pub const IDENTITY: Self = Self([0u8; 32]);
    pub fn is_identity(&self) -> bool;
    pub fn as_bytes(&self) -> &[u8; 32];
    pub fn to_hex(&self) -> String;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenderQuality {
    Preview, // 2560px 拖动预览（33³ 3D LUT + 1/4 分辨率 Guided Filter，目标 ≤16ms）
    Full,    // 「应用」/导出全分辨率高精度渲染
}

#[derive(Clone, Debug, Default)]
pub struct CancelToken { /* Arc<AtomicBool> */ }
impl CancelToken {
    pub fn new() -> Self;
    pub fn cancel(&self);
    pub fn is_cancelled(&self) -> bool;
}

#[derive(Debug, thiserror::Error)]
pub enum AdjustError {
    #[error("无效的图像帧: {0}")]
    InvalidFrame(&'static str),
    #[error("调色任务已取消")]
    Cancelled,
}

/// 主渲染入口：输入/输出均为 BGRA8 `DecodedFrame`，保留 Alpha 与元字段。
/// 若 params.is_identity()，O(1) 直接返回 frame.clone()，零像素开销。
pub fn apply_adjustments(
    frame: &DecodedFrame,
    params: &AdjustmentParams,
    quality: RenderQuality,
    cancel: Option<&CancelToken>,
) -> Result<DecodedFrame, AdjustError>;

#[derive(Clone, Debug)]
pub struct AutoContext {
    pub is_raw_source: bool,      // default: false（RAW 场景请传 true，保护相机原白平衡先验）
    pub preserve_mood: bool,      // default: true（保护日落/夜景氛围不过度漂白）
    pub enable_local_fusion: bool,// default: true（逆光/高动态自动启用 Mertens 融合）
    pub center_weighted: bool,    // default: true（主体居中测光权重）
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SceneClass {
    LowKey,
    Normal,
    HighKey,
    BacklitHighDr,
    HazyLowContrast,
}

#[derive(Clone, Debug)]
pub struct AutoReport {
    pub params: AdjustmentParams,
    pub wb_confidence: f32,               // 0.0..=1.0
    pub estimated_illuminant_rgb: [f32; 3],
    pub scene_class: SceneClass,
    pub haze_score: f32,                  // 0.0..=1.0
    pub dynamic_range_stops: f32,
}

/// 强经典集成自动调色（4 线索投票 AWB + 场景分类联合曝光/色阶/去朦胧/HDR）
/// 在后台线程传入 2560px 显示帧调用，耗时 <15ms，返回可直接填回 UI 滑块的 AdjustmentParams。
pub fn auto_adjust(
    frame: &DecodedFrame,
    ctx: &AutoContext,
) -> Result<AutoReport, AdjustError>;
```

---

## 二、Codex 具体任务清单

### 任务 1：配置扩展（`crates/core/src/config.rs`）
在 `AppConfig` 中新增带 `#[serde(default)]` 的调色保存配置（保证旧 `config.toml` 无缝兼容）：
- `pub adjust_save_mode: AdjustSaveMode`：
  - `SaveAs`（弹出系统对话框另存为，如桌面/任意位置）
  - `Subfolder`（在原图同级目录自动新建子文件夹保存，默认推荐）
- `pub adjust_subfolder_name: String`（默认 `"LumaView 调色"`，非法路径字符做安全清洗）
- `pub adjust_export_format: AdjustExportFormat`（`Jpg` / `Png` / `Tiff`，默认 `Jpg`，JPG 质量默认 `95`）
- 并在设置弹窗中暴露对应选项，同时在调色面板「保存」按钮旁提供下拉/切换入口并自动记住上次选择。

### 任务 2：缓存隔离与参数持久化（`crates/cache`）
1. **L2 缓存键隔离**：
   - 保持未调色图片路径 **零行为改变**（`AdjustmentFingerprint::IDENTITY`）。
   - 若将调色后的显示帧存入 L2 或独立调色缓存，必须使用 `(path, mtime_secs, size_bytes, tier, true_raw, adjustment_fingerprint)`，严格区分「原始解码帧」与「调色帧」，绝不覆盖/污染原始帧，确保按住「对比原图」或点击「重置」时 0ms 回显原图。
2. **redb 参数持久化**（`crates/cache/src/disk.rs`）：
   - 新增独立表 `lumaview_adjust_params_v1: TableDefinition<&[u8; 32], &[u8]>`（键复用 `DiskCache::fingerprint(path, size_bytes, mtime_secs)`，值为 `AdjustmentParams` 的 JSON 字节）。
   - 提供 `get_adjustment_params(...)`、`put_adjustment_params(...)`、`delete_adjustment_params(...)`（当 `params.is_identity()` 时自动删除记录）。
   - **重要**：该表记录用户编辑参数，**不要**随 3600 秒缩略图缓存一起自动过期清除！

### 任务 3：调色抽屉 UI 与无闪图实时预览（`crates/ui`）
1. **入口与布局**：
   - 标题栏/工具栏与右键菜单新增「调色」开关（建议快捷键 `E`，视频条目禁用或隐藏，仅对图片/RAW 生效）。
   - 复用现有 Win11 Fluent 视觉风格，以右侧滑出抽屉展示（与 EXIF 信息面板互斥或顶部 Tab 切换，避免左右挤压画布）。
   - 顶部操作栏：**「自动」**（运行 `auto_adjust` 并将结果填入各滑块 + Toast 简要提示识别场景，如「已自动优化 · 逆光高动态」）、**「按住对比原图」**（或切换开关）、**「重置」**。
   - 12 个基础滑块按分组排布（白平衡 / 色调 / 质感 / 色彩），可选折叠展示「HDR 动态融合 (`local_tone_fusion`)」滑块，支持双击滑块归零、精细拖动与数值显示。
   - 底部固定操作栏：**「应用」**、**「保存 ▼」**（支持一键按记住模式保存，或下拉切换「另存为… / 保存到子文件夹」）。
2. **零闪图、防竞态调度（核心！）**：
   - **严禁原地修改已上传 GPU 的纹理**：每次预览/应用完成均生成新的 `Arc<RenderImage>` 替换 `current_photo.render_image`（并同步更新 `display_frame` 对应的渲染状态），旧的 `Arc<RenderImage>` 必须交由现有 `self.retired_images.retire(...)` 延迟释放。
   - **防闪图底图保留**：拖动或点击「应用」后台计算期间，画面始终保持上一帧稳定显示，绝不清空 `current_photo` 导致闪黑或退回低清缩略图。
   - **取消与代次保护**：
     - 每次滑块变更递增 `adjust_request_seq` 并调用上一次的 `CancelToken::cancel()`，只把最新一次请求丢给后台线程，传入当前 L2 的 2560px 原始 `DecodedFrame` 与 `RenderQuality::Preview`。
     - 回调回到 UI 线程时，必须同时校验 `generation == viewer.generation`、`path == current_photo.path`、`req_seq == latest_seq`；任何一项不匹配直接丢弃结果。
   - **已调色状态保持**：
     - 点击「应用」后：
       1. 将 `AdjustmentParams` 持久化到 `redb`；
       2. 立即把当前预览结果保留在主画布上，并在后台触发 `RenderQuality::Full`（全分辨率源图或当前层真图）渲染，完成后无缝替换当前纹理（若用户处于 1:1 缩放则刷新可见分块）；
       3. 关闭或收起调色面板时，主画布**依然保持已应用的调色效果**；切走再切回该图片时，若 `redb` 中有该版本的调色参数，自动套用渲染。
   - **惰性零开销**：未打开面板且 `redb` 无该图参数时，翻图热路径不触发任何 `lumaview-adjust` 调用。

### 任务 4：安全导出流程与扫描防跳动（`crates/ui/src/app/file_ops.rs`、`crates/codec/src/transform.rs`、`crates/ui/src/app/scan.rs`）
1. **源帧与变换顺序**：
   - 导出前必须基于当前图片的全分辨率原始帧（RAW 文件必须走 `DecodeMode::TrueRaw` 或明确降级提示，严禁把 2560px 显示代理或缩略图静默当原图导出），再依次应用当前旋转/翻转（`apply_transform_bgra`）与 `apply_adjustments(..., RenderQuality::Full, ...)`。
   - 全部解码、调色、编码与对话框（`rfd::FileDialog`）均在 `cx.background_spawn` 后台线程执行，严禁阻塞或重入 GPUI 主线程。
2. **两种保存模式**：
   - **另存为（`SaveAs`）**：打开系统保存对话框（支持 JPG / PNG / TIFF），默认文件名 `<原文件名>_edited.<ext>`，记住上次保存目录。
   - **子文件夹（`Subfolder`）**：在原图父目录下创建 `<adjust_subfolder_name>`（默认 `LumaView 调色`），生成 `<原文件名>.<ext>`；若目标文件已存在，自动尝试 `_1`、`_2`… 直至唯一文件名。
3. **原子写入与绝对防覆盖原图**：
   - 写入前规范化比对源路径与目标路径（Windows 大小写不敏感对比），若相等则直接拒绝并报错，**绝不允许覆盖原图**。
   - 在目标文件**同目录**创建带进程/随机后缀的唯一临时文件（如 `.filename.<pid>.<nonce>.lumaview_tmp`），写入完成后显式调用 `file.sync_all()`，关闭句柄后再原子 `rename` 为最终目标；失败时尽力删除临时文件，绝不留半截损坏文件。
   - 按输出格式处理色彩与通道：JPEG 剥离 Alpha 并高质量编码（Q95，写入 sRGB 色彩标记）；PNG/TIFF 保留有效通道；方向已烘焙进像素，不写入错误旋转 EXIF 导致二次旋转。
4. **目录扫描防闪烁**：
   - `Subfolder` 模式仅创建一级子目录（当前 `scan_directory` 默认不递归或按单目录扫描时请核实 `crates/core/src/scanner.rs` 行为）；若导出目标落在当前正在浏览的目录中（例如用户通过「另存为」直接存回当前目录），导出成功后**不要暴力清空列表**，而是记录当前选中路径，执行安全增量刷新或延迟重扫并按路径重新选中当前原图，确保画布不跳图、索引不漂移。

### 任务 5：集成测试与回归覆盖
请在对应 crate 测试中补充自动化覆盖：
- `AdjustmentParams` 持久化往返（`redb` 写入 / 读取 / identity 删除 / 不被 3600s 过期清理误删）。
- `CacheKey` 隔离测试（原图帧与调色帧互不覆盖）。
- 导出安全测试：目标路径等于源路径被拒绝、同名文件自动生成 `_1`/`_2`、临时文件失败清理、RAW 不会写回原文件。
- 扫描/选中稳定性测试：在当前目录新增导出文件后原路径选中不漂移。

---

## 三、交付约定
- 严禁触碰 `crates/adjust/**`。
- 完成后保持 `cargo check --workspace` 与你所改 crate 的测试全部通过。
- 你完成后告知用户，由 Antigravity 执行最终的全量验证（`scripts/verify-all.ps1`）与文档同步。
