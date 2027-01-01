# Aperturea

Windows 原生相机 RAW 与专业图片查看器 Aperturea，基于 Rust（Edition 2024）与 GPUI 0.3 构建。支持 39 种常见/现代图像与相机专有 RAW 格式（含 RAW+JPG 配对）、大目录单文件首图抢先解码、后台异步目录扫描与多级缓存预取、单实例窗口激活以及 Windows「打开方式」与默认应用集成。

核心分层约束与数据流设计见 [docs/architecture.md](docs/architecture.md)。

## 环境要求

- **操作系统**：Windows 10 / 11（x64）
- **编译工具链**：Rust（支持 Edition 2024，`cargo` 可在 `PATH` 或 `%USERPROFILE%\.cargo\bin`）、MSVC Build Tools 与 Windows SDK
- **脚本环境**：Windows PowerShell 5.1（系统自带）
- **可选（仅打包安装包）**：[Inno Setup 6](https://jrsoftware.org/isinfo.php)（提供 `iscc.exe`）

## 构建、运行与验证

在项目根目录的 PowerShell 中执行：

```powershell
# 一键验证：分层检查 -> 单元测试 -> Clippy (-D warnings) -> Release 构建
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-all.ps1

# 仅检查 crate 分层依赖边界
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-layers.ps1

# 运行已构建的 Release 版本（可选传入图片或目录路径）
.\target\release\lumaview.exe
.\target\release\lumaview.exe "D:\Photos\IMG_0001.JPG"
```

> `scripts/verify-all.ps1` 在 `PATH` 中未找到 `cargo` 时会自动回退到 `$HOME\.cargo\bin\cargo.exe`。

## 目录结构

| 路径 | 说明 |
|---|---|
| `crates/core` | 相册扫描、自然排序、RAW+JPG 配对、导航状态与文件操作策略 |
| `crates/codec` | 图像与相机 RAW 解码、色彩/方向处理、缩放与图像分析（含 WIC HEIF） |
| `crates/cache` | 展示帧与缩略图的调度、内存/磁盘（`redb`）缓存与预取 |
| `crates/platform-win` | Windows 注册表关联、单实例 IPC、回收站、剪贴板与 OLE 拖放 |
| `crates/ui` | GPUI 窗口、视图渲染、交互输入、异步扫描与文件操作编排 |
| `installer/lumaview.iss` | Inno Setup 6 安装包脚本 |
| `scripts/` | 分层检查（`check-layers.ps1`）与全量验证脚本（`verify-all.ps1`） |
| `docs/architecture.md` | 模块边界、解码/渲染链路与回归检查说明 |
| `assets/` | 应用图标等静态资源 |

## 安装说明

- **绿色直接运行**：构建完成后可直接运行 `target\release\lumaview.exe`，在应用设置中可按需注册当前用户的文件关联与默认应用。
- **生成 Windows 安装程序**：本机安装 Inno Setup 6 后，在项目根目录执行：

```powershell
iscc installer\lumaview.iss
```

生成的安装程序位于 `target\installer\Aperturea-0.1.0-Setup-x64.exe`，支持按当前用户（无需管理员权限）或所有用户安装，自动注册 39 种支持格式的右键「打开方式」与默认应用能力，并支持覆盖安装自动关闭进程与干净卸载。\r\n