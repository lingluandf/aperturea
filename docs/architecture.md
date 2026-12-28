# LumaView 核心架构与回归检查

## 模块边界

下表列出允许直接依赖的工作区模块。依赖方向由 `scripts/check-layers.ps1` 从 Cargo 清单核对。脚本也会检查核心层直接引用 GPUI、窗口对话框、剪贴板和 Windows API 的情况。

| 模块 | 工作区依赖 | 职责 |
|---|---|---|
| core | 无 | 相册扫描、配对、图层、导航状态、文件操作策略 |
| codec | core | RAW 容器、像素解码、方向、缩放、图像分析。Windows HEIF 的 WIC 适配仍在这里 |
| cache | core、codec | 请求调度、缓存、预取和结果事件 |
| platform-win | 无 | Windows 文件操作、注册表、单实例、拖放 |
| ui | 上述四个模块 | 组合服务、路由输入、维护窗口和纹理生命周期 |

每次增加本地依赖，先运行 `pwsh -File scripts/check-layers.ps1`。它检查直接依赖，不能发现同一个模块内的职责混用。

## 从选图到显示

1. `core/src/state.rs` 的 ViewerState 统一选择索引、图层、翻图方向和请求代次。双图模式保留左图，右图跟随当前选择。
2. `ui/src/app/navigation.rs` 负责切换后的动画、清空旧状态及提交主图和缺失左图。删除前确认显示帧和操作目标一致。
3. `cache/src/display.rs` 在同一把锁内完成内存查找、任务接管、取消和完成登记。解码期间释放锁。后台预取升为当前页时，前台线程也能领取任务，只有一个线程实际解码。
4. `cache/src/thumbnails.rs` 独立处理缩略图及分析数据。内存与磁盘都按路径、大小、修改秒数识别版本。活动请求加入未完成的预取时会补发分析结果。损坏的磁盘 JPEG 回退到源文件。
5. `ui/src/app/presentation.rs` 按代次、索引、路径与分辨率层级分派结果。纹理复用还要确认源帧身份。焦点峰值和曝光警告跟随源帧，左右窗格可以独立完成。
6. `ui/src/app/zoom.rs` 把完整预览和可见区域分块分开。全分辨率解码仍然持有整图，视口只上传当前需要的 768 像素分块。复制与另存继续使用带变换的完整预览。

## 修改后验证

在已配置 MSVC、Windows SDK 和 GPUI 构建工具的终端运行。

```powershell
pwsh -File scripts/check-layers.ps1
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked
```

手测时覆盖大图 1:1 后平移到四角和恢复适应、双图切换与交换、重新打开目录后的缩略图回显。删除保护只用临时副本测试。合成 RAW 用例覆盖容器解析和方向规则，实际传感器解码、色彩和速度需另用相机原片验证。

## 后续边界

- `ui/src/app/file_ops.rs` 已将删除、重命名、剪贴板、另存、拖拽导出、外部编辑器与默认应用注册从 `app.rs` 剥离，并将系统文件对话框与 `ShellExecuteW` 移至后台线程执行，避免 GPUI 主线程重入崩溃。
- `ui/src/app/scan.rs` 已将目录扫描与重扫改为后台异步执行，并通过请求代次丢弃过期结果。
- `cache/src/display.rs` 对超过 L2 预算 25% 的 `FullRes` 帧不再驻留 L2，退出 1:1 或切图后可立即释放显存/内存；极大 RAW 的传感器显影峰值仍需用真实相机原片实测。
- RAW+JPG 按各自的文件大小和修改时间取缓存，列表继续按合计大小排序。版本来自目录扫描，同路径、同大小、同秒覆盖仍无法区分。
