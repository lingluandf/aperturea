# Changelog

All notable changes to Aperturea will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.0.1] - 2027-01-01

> 首个公开预览发布版本，对外使用产品名 Aperturea。内部 crate 名称仍保留 lumaview，以保证现有依赖和缓存协议稳定。

### Public preview
- Published the first public Windows preview of Aperturea.
- Added a generated Aperturea application icon and branded installer metadata.
- Added a real viewer screenshot using a synthetic demo image with no personal content.

### Added
- **原生 Windows 图像与 RAW 引擎**：基于 Rust（Edition 2024）与 GPUI 0.3（Direct3D 11），支持 15 种常见/现代图像格式与 24 种相机专有 RAW 格式，支持 RAW+JPG 智能配对与图层切换（JPG / RAW 预览 / 真 RAW）。
- **极速启动与多级缓存**：大目录单文件首图抢先解码与后台自然排序无闪烁合并，四级缓存（VRAM / L2 RAM / `redb` 磁盘缓存 / ±10 预取），以及超大图分块渲染与 L2 内存预算保护。
- **看图与专业检视工具**：120Hz 弹簧缩放/惯性平移、2-Up 双图同步对比、EXIF 与直方图抽屉、焦点峰值热力图、高光/暗部溢出警示、胶片条、幻灯片播放、深浅色主题与快捷键速查面板（`F1` / `?`）。
- **Windows 系统集成与安装器**：单实例命名管道转发与窗口前置激活、右键「打开方式」与默认应用注册（支持 HKCU/HKLM 检测）、独立 STA 线程 OLE 拖出、回收站删除、批量重命名、外部编辑器调用，以及 Inno Setup 6 安装脚本（`installer/lumaview.iss`）。
- **诊断与工程化**：`%LOCALAPPDATA%\LumaView\logs\` 滚动文件日志与 panic 崩溃记录、crate 分层依赖守卫（`scripts/check-layers.ps1`）、Windows PowerShell 5.1 全量验证脚本（`scripts/verify-all.ps1`）与 GitHub Actions Windows CI 配置。\r\n