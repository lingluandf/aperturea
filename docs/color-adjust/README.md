# LumaView 一期调色功能总清单与协作规范

> 状态：接口已冻结。Antigravity 正在实现引擎层（`crates/adjust`），Codex 可按 [CODEX_TASKS.md](./CODEX_TASKS.md) 并行实现 UI、缓存接线、导出与集成测试。
> 双方完成后，由 Antigravity 统一执行全量验证（`scripts/verify-all.ps1`）。

## 一、核心产品目标与约束

1. **原位应用，零闪图**：在看图主页面侧边抽屉完成基础调色，点击「应用」后直接在当前页面呈现调色后的成图，不跳转、不黑屏、不回退旧图。
2. **绝不覆盖原图，两种保存方式可选并记忆**：
   - **方式 A（另存为）**：弹出系统保存对话框，支持保存到桌面或任意位置。
   - **方式 B（子文件夹导出）**：在原图所在目录自动创建子文件夹（默认 `LumaView 调色`，可在设置中自定义名称），自动写入副本；同名文件自动追加 `_1`、`_2`。
   - **RAW 规则**：RAW 原片永不覆盖，始终导出为 JPG / TIFF / PNG 副本，且导出源必须为真图帧（不得误用显示代理或缩略图）。
3. **零性能拖累**：
   - 未打开调色面板且当前图无已保存调色参数时，翻图链路 **0 开销**。
   - 拖动滑块在 2560px 显示代理上目标耗时 **≤ 16 ms**，支持即时取消过期任务（generation / `CancelToken`）。
4. **强经典自动调色（无神经网络模型）**：
   - 多线索集成自动白平衡（Shades-of-Gray $p=6$ + 一阶 Grey-Edge + 普朗克轨迹亮部中性点 + Grayness-Index 灰像素收敛，按置信度与色度多样性加权投票，RAW/日落/夜景带防过度校正阻尼）。
   - 联合求解自动曝光与色阶（场景分类 + 对数平均亮度 Key + 中心加权 + 严格 RGB 高光防裁剪约束 + 0.5%/99.5% 端点拉伸）。
   - 混合去朦胧（暗通道先验 DCP + 颜色衰减先验 CAP + 天空光滑区保护 + Fast Guided Filter 透射率细化 + 透射率下限防噪点爆炸）。
   - 逆光/高动态范围场景自动触发单图伪多曝光 Mertens 多尺度金字塔融合（`local_tone_fusion`），仅在「自动」或参数非零时启用，不拖累普通滑块拖动。

## 二、一期滑块清单（12 项 + 自动融合权重）

| 分组 | 字段名 | 中文标签 | 范围 | 默认值 | 计算路径 |
|---|---|---|---|---|---|
| 白平衡 | `temperature` | 色温 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（Bradford CAT） |
| 白平衡 | `tint` | 色调 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（Bradford CAT） |
| 色调 | `exposure` | 曝光 | `-4.0..=4.0` EV | `0.0` | 全局 33³ LUT（线性光 + 电影感高光滚降） |
| 色调 | `contrast` | 对比度 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（18% 中灰感知 S 曲线） |
| 色调 | `highlights` | 高光 | `-100.0..=100.0` | `0.0` | Fast Guided Filter 局部基底/细节分解 |
| 色调 | `shadows` | 阴影 | `-100.0..=100.0` | `0.0` | Fast Guided Filter 局部基底/细节分解 |
| 色调 | `whites` | 白色 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（高光肩部平滑映射） |
| 色调 | `blacks` | 黑色 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（暗部趾部平滑映射） |
| 质感 | `clarity` | 清晰度 | `-100.0..=100.0` | `0.0` | Fast Guided Filter 中间调局部微对比 |
| 质感 | `dehaze` | 去朦胧 | `-100.0..=100.0` | `0.0` | DCP + CAP + 天空保护 + Guided 细化 |
| 色彩 | `vibrance` | 自然饱和度 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（低饱和提亮 + 肤色保护） |
| 色彩 | `saturation` | 饱和度 | `-100.0..=100.0` | `0.0` | 全局 33³ LUT（保亮度色度缩放） |
| 智能增强 | `local_tone_fusion` | HDR 动态融合 | `0.0..=1.0` | `0.0` | 单图伪多曝光 Mertens 金字塔融合（自动或手动微调） |

## 三、文件所有权边界（严禁越界冲突）

| 归属方 | 负责目录 / 文件 | 职责 |
|---|---|---|
| **Antigravity** | `crates/adjust/**`、`Cargo.toml`（注册 workspace member）、`Cargo.lock`、`scripts/check-layers.ps1`、`docs/color-adjust/**` | 调色引擎、LUT、局部滤波、去朦胧、Mertens 融合、强经典自动算法、单元测试与性能基准 |
| **Codex** | `crates/core/src/config.rs`（保存模式配置项）、`crates/cache/**`、`crates/codec/src/transform.rs`（如需增强导出元数据/原子写）、`crates/ui/**` | 调色抽屉 UI、一键自动按钮、应用/重置/前后对比、保存两种模式、generation 取消与纹理安全替换、缓存键与 redb 参数持久化、扫描目录增量刷新与集成测试 |

> [!IMPORTANT]
> Antigravity 不会修改 `crates/core`、`crates/cache`、`crates/codec`、`crates/ui`、`crates/platform-win`；Codex 请不要修改 `crates/adjust/**`。

## 四、总体进度追踪清单

### Antigravity（引擎层）
- [x] 输出总清单与 Codex 交接文档（`docs/color-adjust/`）
- [x] 注册 `lumaview-adjust` crate 与 `scripts/check-layers.ps1` 分层规则
- [x] 冻结并实现 `AdjustmentParams`、`AdjustmentFingerprint`、`CancelToken`、`RenderQuality`、`AdjustError`
- [x] 实现线性光 + Bradford CAT + 33³ 四面体插值 3D LUT（`rayon` 并行）
- [x] 实现 Fast Guided Filter 基底/细节分解（高光、阴影、清晰度）
- [x] 实现 DCP + CAP + 天空保护 + Guided 细化去朦胧
- [x] 实现单图伪多曝光 Mertens 多尺度融合
- [x] 实现强经典集成自动调色引擎（4 线索投票 AWB + 场景分类联合曝光/色阶/去朦胧/HDR）
- [x] 单元测试、边界与取消测试、2560px 预览性能基准
- [x] 单独通过 `check-layers.ps1`、`cargo test -p lumaview-adjust`、`cargo clippy`

### Codex + 联调收尾（UI / 缓存 / 导出 / 集成层 — 详见 [CODEX_TASKS.md](./CODEX_TASKS.md)）
- [x] 扩展 `AppConfig` 保存偏好（`AskEveryTime` / `Desktop` / `Subfolder` + 安全清洗子文件夹名 + 默认导出格式/质量）
- [x] `CacheKey` 增加 `AdjustmentFingerprint`，L2 隔离原始帧 / 调色帧；`redb` 新增非过期参数持久化表（归零自动删除）
- [x] UI 右侧 Win11 Fluent 调色抽屉（全部 13 个可拖拽滑块 + 零点归零 + 「智能自动」「对比原图」「重置」「应用」「保存副本」+ 快捷键 `A`）
- [x] 拖动实时预览 + 后台全分辨率渲染（`viewer_generation` 与 `request_seq` 分离 + `CancelToken` + `retired_images` 安全回收 + 1:1 分块失效同步）
- [x] 「保存副本」后台全分辨率导出（另存为 / 桌面 / 原图子文件夹），原子写 + 失败清理临时文件 + 同名 `_1`/`_2` + 严禁覆盖原图 + RAW 走真帧
- [x] 导出至当前浏览目录时无闪烁刷新并保持当前原图选中
- [x] 集成测试与回归覆盖

### 最终合流验收
- [x] 运行全量分层检查、全工作区单测/集成测试、Clippy (`-D warnings`) 与 Release 构建全绿
- [x] 更新 `docs/architecture.md` 与 `docs/color-adjust/README.md`

## 五、V2 专业调色与双轨智能引擎升级（已完成）

详见完整设计方案：[v2-master-plan.md](./v2-master-plan.md)

- **UI 色彩统一与零卡顿同步架构**：
  - 标题栏「调色」统一为无框单色图标按钮（带角落细小状态点）；浅/深色主题统一 `palette.surface` 表面色、统一高对比度激活色与中性滑块手柄；移除刺眼亮蓝 `[应用]` 色块（修改即时生效 + 50 步 `Ctrl+Z`/`Ctrl+Y` 撤销重做 + 底部紧凑副本导出栏）。
  - 彻底根治直方图/曲线脱节与拖动卡顿：`begin_preview` 与 `begin_full` 令牌分离（全分辨率后台任务绝不取消实时预览）；拖动滑块与曲线时自动走 1280px 缓存代理 + 单请求合并 + `SourceSpatialCache` 缓存复用；松手即出 2560px 高清帧并实时刷新抽屉与信息卡共享的 `live_histogram`，450ms 后自动防抖升级全分辨率。
- **场景引用线性 `f32` 专业调色管线 (`PARAMS_VERSION = 2`)**：
  - 新增灰点白平衡吸管、色温/色调/彩虹渐变滑轨、Fritsch-Carlson 单调三次矢量曲线（`综合/R/G/B` 交互式拖拽 + 实景直方图底图）、8 通道选择性 HSL、OkLab 阴影/高光分离色调、噪声门控边缘锐化、光学径向暗角、以及各分区独立眼睛开关与归零。
- **双轨智能调色与零打扰首次引导**：
  - **路线 2（默认）本地超轻量 AI 3D LUT**：5 基线性/OkLab 摄影变换 + `<12ms` 离线内容权重预测与白盒可编辑映射。
  - **路线 3 云端视觉大模型（OpenAI 兼容 BYOK）**：`crates/platform-win/src/http.rs` 原生 WinHTTP 零新增第三方库客户端 + `crates/adjust/src/ai_prompt.rs` 手把手教学级系统提示词 + 客观测光体检单 + 160px `CandidateVerifier` 高光/暗部防裁剪护栏。
  - 首次启动欢迎窗与设置页「智能调色与 AI」标签统一提供精简 5–10 字优缺点说明，无重复弹窗打扰。

## 六、V3 多品牌胶片模拟 + Intel AI Boost NPU 本地语义加速（已完成）

- **20 款多品牌旗舰胶片/相机引擎 + 外部 LUT 热加载**：
  - 10 款物理光谱实测 `.cube` LUT（CC BY-SA 4.0 / MIT，紧致 21³ `u16` 封装于 `crates/adjust/assets/film_luts_21.bin`，仅 543 KB，署名与许可见根目录 [THIRD_PARTY_LUTS.md](../../THIRD_PARTY_LUTS.md)）+ 10 款自研线性/OkLab 相机色彩科学模型（柯达 2383 / CineStill 800T / Portra 400 / Gold 200 / Ektar 100 / Kodachrome 64 / Aerocolor IV / Tri-X 400；富士 Classic Chrome / Classic Neg / Pro 400H / Velvia 100 / Eterna 500T / Acros 100；徕卡 M9 CCD 彩色 & 纪实黑白；理光 GR 正片 / 负片 / 高对比黑白；宾得春红 Harubeni）。
  - 内置标准 Adobe `.cube`（1D/3D）与 RawTherapee `HaldCLUT .png` 解析器（`crates/adjust/src/lut_io.rs`），支持一键导入到 `%APPDATA%\LumaView\luts\` 并自动热加载。
- **物理胶片光学与有机颗粒**：
  - 线性光 4 尺度指数 PSF 光学红晕（`crates/adjust/src/halation.rs`，参考 MIT `proofgauge/halation`）+ 暖调高光柔焦 Bloom，结合语义掩码在夜景霓虹自动释放红晕、白天晴空自动抑制云层红边。
  - 确定性 3-Octave 亮度自适应银盐有机颗粒（`crates/adjust/src/grain.rs`），拖动零闪烁，并根据原图暗部高 ISO 噪点自动衰减叠加量。
- **零体积动态 Intel AI Boost NPU 推理栈 (`crates/platform-win/src/npu_ort.rs`)**：
  - 通过标准 Windows AppModel 注册表动态发现系统预装的 Windows ML `onnxruntime.dll` 与 Intel 官方 `onnxruntime_providers_openvino_plugin.dll`，无需在安装包内捆绑 160 MB OpenVINO 运行时；普通看图 0 内存 / 0 启动开销，仅在打开调色抽屉时懒加载，并启用 `cache_dir` (`%LOCALAPPDATA%\LumaView\npu_cache\`) 持久化 NPU 编译缓存。
  - 三合一开源语义模型包（按需一键下载至 `%APPDATA%\LumaView\models\`，总计 ~27 MB，国内 `hf-mirror.com` 镜像优先）：`SegFormer-B0` (ADE20K 150 类，27 ms) + `MediaPipe Selfie Multiclass` (真人脸/皮肤精修掩码，9 ms) + `HuiZeng Image-Adaptive-3DLUT` (MIT-Adobe FiveK 神经底片预校准，5 ms) —— 实测 Intel Core Ultra 5 226V NPU 4000 全链路仅 ~41 ms。
  - 自动 4 级回退：`Intel AI Boost NPU` → `Intel GPU (OpenVINO)` → `ONNX Runtime CPU` → 内置纯 Rust 启发式引擎。
- **右侧抽屉升级 `胶片滤镜 | 专业调色` 双标签 UI**：
  - 实时当前照片 144px 双列胶片预览墙 + 品牌筛选 + AI 场景 Top-3 推荐 + 实时推理设备/耗时徽章 + 7 项光学/适配白盒滑块；云端视觉大模型同样完整识别全部 20 款胶片 ID 与光学参数。
