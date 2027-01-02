# Aperturea v1.5.1

## 中文更新日志

`Aperturea v1.5.1` 彻底打通了**防限流 / 国内高可用版本检查、手动检查更新入口，以及带异常自动回滚的一键原地更新与重启闭环**。

### 核心更新

- **三层防限流与国内高可用版本发现**：
  - 优先通过 `releases/latest` 302 跳转 + `SHA256SUMS.txt` 零限流检查更新（彻底解决 GitHub 匿名 API 403 限流问题）；
  - 失败时自动回退 GitHub REST API 与 4 个实测可用加速镜像节点（`cdn.gh-proxy.org` / `gh-proxy.com` / `edgeone.gh-proxy.org` / `gh-proxy.org`，移除已失效节点），全程强制核对官方发布的 SHA256 校验值。
- **一键原地升级、自动重启与失败回滚**：
  - 自动识别**安装版**与**便携版**：安装版通过静默 Inno Setup 原地覆盖升级（保留安装路径与系统注册表信息），便携版原子热替换 `lumaview.exe`；
  - 更新前自动备份 `lumaview.exe.bak`，升级完成后自动重启并回到之前正在浏览的照片或图库目录；若更新过程失败或新版异常闪退，自动还原旧版并重新拉起。
- **随时手动检查更新**：
  - 在**偏好设置顶栏**（版本号右侧实时显示状态）与**顶栏「更多 (`...`)」菜单**新增「检查更新」入口，接入防重入任务守卫。

### 构建产物

- `Aperturea-1.5.1-Setup-x64.exe` — Windows x64 中文安装程序（推荐）
- `Aperturea-1.5.1-Portable-x64.zip` — Windows x64 绿色便携压缩包
- `SHA256SUMS.txt` — 发布产物 SHA256 校验清单

---

## English Release Notes

`Aperturea v1.5.1` completes the end-to-end **rate-limit-proof update discovery, manual Check for Updates UI, and rollback-safe one-click in-place update & restart flow**.

### Highlights

- **3-Tier Rate-Limit-Proof & Mirror-Resilient Discovery**: Uses zero-rate-limit `releases/latest` redirect + `SHA256SUMS.txt` first, falling back to GitHub REST API and 4 live-verified release proxy mirrors (`cdn.gh-proxy.org`, `gh-proxy.com`, `edgeone.gh-proxy.org`, `gh-proxy.org`). Every download requires exact SHA256 verification.
- **One-Click In-Place Upgrade with Automatic Rollback**: Automatically detects Installer (`unins000.exe`) vs Portable mode, backs up `lumaview.exe.bak`, performs silent Inno Setup upgrade or atomic portable binary hot-swap, relaunches directly into the photo/folder you were viewing, and automatically restores the previous working build if anything fails.
- **Manual Check for Updates**: Added live status pill in the Settings header and a "Check for Updates" entry in the More (`...`) menu backed by `UpdateTaskGuard`.

### Artifacts

- `Aperturea-1.5.1-Setup-x64.exe`
- `Aperturea-1.5.1-Portable-x64.zip`
- `SHA256SUMS.txt`
