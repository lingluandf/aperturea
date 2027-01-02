//! GitHub Release discovery, SHA256-verified download, and rollback-safe in-place updater.
//!
//! Discovery uses a 3-tier strategy so anonymous GitHub API rate limits (60 req/hr per IP)
//! and mainland-China connectivity issues never break update checks:
//! 1. **Zero-rate-limit primary**: `HEAD https://github.com/<repo>/releases/latest` redirect
//!    to `/releases/tag/vX.Y.Z` + verified `SHA256SUMS.txt` (official -> live public proxies).
//! 2. **GitHub REST API fallback**: `GET https://api.github.com/repos/<repo>/releases/latest`
//!    reading native asset `digest: sha256:...`.
//! 3. **China mirror fallback**: proxy-fetched `Cargo.toml` workspace version verified strictly
//!    against the published release's `vX.Y.Z/SHA256SUMS.txt` (unreleased commits without a
//!    matching `SHA256SUMS.txt` release artifact are rejected).
//!
//! Every downloaded archive/installer MUST pass exact SHA256 verification before any staging,
//! replacement, or launch occurs.

use std::path::{Path, PathBuf};

/// Live-verified public GitHub release proxy nodes (tried only AFTER official GitHub fails).
const PUBLIC_RELEASE_PROXIES: [&str; 4] = [
    "https://cdn.gh-proxy.org/",
    "https://gh-proxy.com/",
    "https://edgeone.gh-proxy.org/",
    "https://gh-proxy.org/",
];

pub const APERTUREA_REPOSITORY: &str = "lingluandf/aperturea";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallMode {
    /// Installed via Inno Setup (`unins000.exe` exists beside `lumaview.exe`).
    Installer,
    /// Portable standalone executable / extracted archive.
    Portable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestRelease {
    pub tag: String,
    pub title: String,
    pub html_url: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InPlaceUpdateRequest {
    /// Verified downloaded `.exe` (Inno Setup) or `.zip` (Portable) path.
    pub asset_path: PathBuf,
    /// `true` for Inno Setup installer `.exe`, `false` for portable `.zip`.
    pub asset_is_installer: bool,
    /// Full path to the currently running `lumaview.exe`.
    pub current_exe: PathBuf,
    /// Process ID of the currently running `lumaview.exe` to wait on before replacement.
    pub current_pid: u32,
    /// Optional photo or folder path to reopen automatically after restart.
    pub relaunch_arg: Option<PathBuf>,
}

/// Detects whether the current executable belongs to an Inno Setup installation or a portable folder.
pub fn detect_install_mode(current_exe: &Path) -> InstallMode {
    if let Some(dir) = current_exe.parent()
        && (dir.join("unins000.exe").is_file() || dir.join("unins000.dat").is_file())
    {
        return InstallMode::Installer;
    }
    InstallMode::Portable
}

/// Selects the best release asset for the active installation mode.
pub fn preferred_asset_for_mode(
    release: &LatestRelease,
    mode: InstallMode,
) -> Option<ReleaseAsset> {
    let find_setup = || {
        release
            .assets
            .iter()
            .find(|asset| asset.name.ends_with("-Setup-x64.exe"))
    };
    let find_portable = || {
        release
            .assets
            .iter()
            .find(|asset| asset.name.ends_with("Portable-x64.zip"))
    };
    match mode {
        InstallMode::Installer => find_setup().or_else(find_portable).cloned(),
        InstallMode::Portable => find_portable().or_else(find_setup).cloned(),
    }
}

pub fn parse_latest_release_json(body: &str) -> Result<LatestRelease, String> {
    #[derive(serde::Deserialize)]
    struct ApiRelease {
        tag_name: String,
        name: Option<String>,
        html_url: String,
        assets: Vec<ApiAsset>,
    }
    #[derive(serde::Deserialize)]
    struct ApiAsset {
        name: String,
        browser_download_url: String,
        size: u64,
        digest: Option<String>,
    }
    let release: ApiRelease =
        serde_json::from_str(body).map_err(|e| format!("Release JSON 无效: {e}"))?;
    let assets = release
        .assets
        .into_iter()
        .map(|asset| ReleaseAsset {
            name: asset.name,
            download_url: asset.browser_download_url,
            size: asset.size,
            sha256: asset
                .digest
                .and_then(|d| d.strip_prefix("sha256:").map(str::to_owned)),
        })
        .collect();
    Ok(LatestRelease {
        tag: release.tag_name,
        title: release.name.unwrap_or_default(),
        html_url: release.html_url,
        assets,
    })
}

/// Extracts the release tag (e.g. `v1.5.0`) from a GitHub `/releases/tag/<tag>` redirect URL.
pub fn parse_tag_from_release_location(location: &str) -> Option<String> {
    let trimmed = location.trim();
    let (_, tail) = trimmed.rsplit_once("/releases/tag/")?;
    let clean = tail
        .split(['?', '#', '/'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(clean.to_string())
}

/// Parses a standard `SHA256SUMS.txt` file (`<64-hex>  <filename>`) into a `LatestRelease`.
pub fn parse_sha256sums_manifest(tag: &str, sums_text: &str) -> Result<LatestRelease, String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err("Release 标签为空".into());
    }
    let mut assets = Vec::new();
    for raw_line in sums_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = name_raw.trim_start_matches('*').to_string();
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
            continue;
        }
        let download_url = format!(
            "https://github.com/{APERTUREA_REPOSITORY}/releases/download/{tag}/{name}"
        );
        assets.push(ReleaseAsset {
            name,
            download_url,
            size: 0,
            sha256: Some(hash.to_ascii_lowercase()),
        });
    }
    if assets.is_empty() {
        return Err(format!("Release {tag} 的 SHA256SUMS.txt 未包含有效构建产物"));
    }
    Ok(LatestRelease {
        tag: tag.to_string(),
        title: format!("Aperturea {tag}"),
        html_url: format!("https://github.com/{APERTUREA_REPOSITORY}/releases/tag/{tag}"),
        assets,
    })
}

/// Extracts `[workspace.package] version = "X.Y.Z"` from `Cargo.toml` for China-mirror discovery.
pub fn parse_workspace_version_from_cargo_toml(toml_text: &str) -> Option<String> {
    let mut in_ws_pkg = false;
    for raw in toml_text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_ws_pkg = line == "[workspace.package]";
            continue;
        }
        if in_ws_pkg && let Some(rest) = line.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val = after_eq.trim().trim_matches('"').trim();
                if !val.is_empty() && val.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

pub fn is_newer_version(current: &str, latest_tag: &str) -> bool {
    fn parts(value: &str) -> [u64; 3] {
        let value = value.trim().trim_start_matches('v');
        let mut out = [0; 3];
        for (idx, part) in value.split('.').take(3).enumerate() {
            out[idx] = part.parse().unwrap_or(0);
        }
        out
    }
    parts(latest_tag) > parts(current)
}

#[cfg(windows)]
fn fetch_sha256sums_for_tag(tag: &str) -> Result<LatestRelease, String> {
    let official_url =
        format!("https://github.com/{APERTUREA_REPOSITORY}/releases/download/{tag}/SHA256SUMS.txt");
    let mut last_err = String::new();
    for url in release_download_candidates(&official_url) {
        match crate::http::get_text(&url, 10_000, 64 * 1024) {
            Ok(resp) if resp.status == 200 => match parse_sha256sums_manifest(tag, &resp.body) {
                Ok(rel) => return Ok(rel),
                Err(e) => last_err = e,
            },
            Ok(resp) => last_err = format!("SHA256SUMS.txt 返回 HTTP {}", resp.status),
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(if last_err.is_empty() {
        format!("无法获取 {tag} 的 SHA256SUMS.txt")
    } else {
        last_err
    })
}

#[cfg(windows)]
pub fn fetch_latest_release() -> Result<LatestRelease, String> {
    let mut errors: Vec<String> = Vec::new();

    // Tier 1: Zero-rate-limit GitHub /releases/latest 302 redirect + SHA256SUMS.txt
    let latest_page = format!("https://github.com/{APERTUREA_REPOSITORY}/releases/latest");
    match crate::http::probe_redirect_location(&latest_page, 8_000) {
        Ok(loc) => {
            if let Some(tag) = parse_tag_from_release_location(&loc) {
                match fetch_sha256sums_for_tag(&tag) {
                    Ok(rel) => return Ok(rel),
                    Err(e) => errors.push(format!("校验清单拉取失败: {e}")),
                }
            } else {
                errors.push(format!("重定向地址未包含版本号: {loc}"));
            }
        }
        Err(e) => errors.push(format!("GitHub 最新页直连失败: {e}")),
    }

    // Tier 2: Official GitHub REST API (carries sizes, titles & native sha256 digests)
    let api_url = format!("https://api.github.com/repos/{APERTUREA_REPOSITORY}/releases/latest");
    match crate::http::get_text(&api_url, 10_000, 512 * 1024) {
        Ok(resp) if resp.status == 200 => match parse_latest_release_json(&resp.body) {
            Ok(rel) => return Ok(rel),
            Err(e) => errors.push(e),
        },
        Ok(resp) => errors.push(format!("GitHub API 返回 HTTP {}", resp.status)),
        Err(e) => errors.push(format!("GitHub API 请求失败: {e}")),
    }

    // Tier 3: China-mirror fallback (discover version from Cargo.toml, strictly verified against
    // published vX.Y.Z/SHA256SUMS.txt so unpublished versions are never offered)
    let raw_cargo =
        format!("https://raw.githubusercontent.com/{APERTUREA_REPOSITORY}/master/Cargo.toml");
    for proxy in PUBLIC_RELEASE_PROXIES {
        let candidate = format!("{proxy}{raw_cargo}");
        if let Ok(resp) = crate::http::get_text(&candidate, 8_000, 64 * 1024)
            && resp.status == 200
            && let Some(ver) = parse_workspace_version_from_cargo_toml(&resp.body)
        {
            let tag = format!("v{ver}");
            if let Ok(rel) = fetch_sha256sums_for_tag(&tag) {
                return Ok(rel);
            }
        }
    }

    Err(format!(
        "无法连接 GitHub 或加速节点检查更新（{}）",
        errors.first().map(String::as_str).unwrap_or("网络超时")
    ))
}

#[cfg(not(windows))]
pub fn fetch_latest_release() -> Result<LatestRelease, String> {
    Err("当前平台不支持 GitHub Release 检查".into())
}

#[cfg(windows)]
pub fn download_verified_asset(
    asset: &ReleaseAsset,
    dest: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String, String> {
    download_verified_asset_with(asset, dest, &mut on_progress, |url, path, progress| {
        crate::http::download_file(url, path, 300_000, progress)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
}

#[cfg(windows)]
fn download_verified_asset_with(
    asset: &ReleaseAsset,
    dest: &Path,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
    mut download: impl FnMut(
        &str,
        &Path,
        &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<(), String>,
) -> Result<String, String> {
    let expected = asset
        .sha256
        .as_deref()
        .ok_or_else(|| "Release 缺少 SHA256 digest，已停止更新".to_string())?;
    let mut last_error = String::new();
    for url in release_download_candidates(&asset.download_url) {
        if let Err(err) = download(&url, dest, on_progress) {
            last_error = err.to_string();
            continue;
        }
        let mut file = std::fs::File::open(dest).map_err(|e| format!("打开下载文件失败: {e}"))?;
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 128 * 1024];
        loop {
            let read = std::io::Read::read(&mut file, &mut buf)
                .map_err(|e| format!("计算 SHA256 失败: {e}"))?;
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read]);
        }
        let actual = format!("{:x}", hasher.finalize());
        if actual.eq_ignore_ascii_case(expected) {
            return Ok(url);
        }
        let _ = std::fs::remove_file(dest);
        last_error = format!("SHA256 不匹配，期望 {expected}，实际 {actual}");
    }
    Err(last_error)
}

#[cfg(not(windows))]
pub fn download_verified_asset(
    _asset: &ReleaseAsset,
    _dest: &Path,
    _on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String, String> {
    Err("当前平台不支持 Release 下载".into())
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Builds a self-cleaning PowerShell helper script that performs a rollback-safe in-place update:
/// 1. Waits for the old Aperturea PID to exit and release file locks.
/// 2. Backs up `lumaview.exe` to `lumaview.exe.bak`.
/// 3. Applies either silent Inno Setup upgrade (`Setup-x64.exe /VERYSILENT /DIR=...`)
///    or atomic portable binary extraction (`Portable-x64.zip`).
/// 4. Relaunches the upgraded binary (reopening `relaunch_arg` if provided) and verifies it
///    stays alive briefly; on any error, restores `lumaview.exe.bak` and relaunches the prior build.
pub fn build_in_place_updater_script(req: &InPlaceUpdateRequest, script_path: &Path) -> String {
    let exe_str = ps_single_quote(&req.current_exe.to_string_lossy());
    let install_dir = req
        .current_exe
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir_str = ps_single_quote(&install_dir);
    let asset_str = ps_single_quote(&req.asset_path.to_string_lossy());
    let script_str = ps_single_quote(&script_path.to_string_lossy());
    let relaunch_str = match &req.relaunch_arg {
        Some(p) => ps_single_quote(&p.to_string_lossy()),
        None => "''".to_string(),
    };
    let is_installer = if req.asset_is_installer { "$true" } else { "$false" };
    let old_pid = req.current_pid;

    format!(
        r#"$ErrorActionPreference = 'Stop'
$oldPid = {old_pid}
$targetExe = {exe_str}
$installDir = {dir_str}
$assetPath = {asset_str}
$isInstaller = {is_installer}
$relaunchArg = {relaunch_str}
$selfScript = {script_str}
$backupExe = "$targetExe.bak"
$stageDir = Join-Path $env:TEMP "aperturea-stage-$oldPid"
$logPath = Join-Path $env:LOCALAPPDATA "LumaView\logs\updater.log"

function Write-Log([string]$msg) {{
    try {{
        $ld = Split-Path -Parent $logPath
        if (-not (Test-Path -LiteralPath $ld)) {{ New-Item -ItemType Directory -Path $ld -Force | Out-Null }}
        $ts = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
        Add-Content -LiteralPath $logPath -Value "[$ts] $msg" -Encoding UTF8
    }} catch {{}}
}}

function Test-ValidPe([string]$path) {{
    if (-not (Test-Path -LiteralPath $path)) {{ return $false }}
    $fi = Get-Item -LiteralPath $path
    if ($fi.Length -lt 65536) {{ return $false }}
    $fs = [IO.File]::OpenRead($path)
    try {{
        $b0 = $fs.ReadByte(); $b1 = $fs.ReadByte()
        return ($b0 -eq 0x4D -and $b1 -eq 0x5A)
    }} finally {{
        $fs.Dispose()
    }}
}}

function Start-App([string]$exe, [string]$arg) {{
    if ([string]::IsNullOrWhiteSpace($arg)) {{
        return Start-Process -FilePath $exe -PassThru
    }} else {{
        return Start-Process -FilePath $exe -ArgumentList "`"$arg`"" -PassThru
    }}
}}

function Show-RollbackAlert([string]$reason) {{
    if ($env:APERTUREA_UPDATER_NO_UI -eq '1') {{ return }}
    try {{
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction SilentlyContinue
        [System.Windows.Forms.MessageBox]::Show(
            "Aperturea 原地更新失败，已自动回滚至原版本。`r`n原因：$reason",
            "Aperturea 更新回滚",
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Warning
        ) | Out-Null
    }} catch {{}}
}}

Write-Log "Updater started: pid=$oldPid installer=$isInstaller asset=$assetPath target=$targetExe"

# 1. Wait for current process to exit (up to 20s)
for ($i = 0; $i -lt 100; $i++) {{
    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 200
}}
Start-Sleep -Milliseconds 350

# 2. Backup existing executable before mutation
$backedUp = $false
if (Test-Path -LiteralPath $targetExe) {{
    Copy-Item -LiteralPath $targetExe -Destination $backupExe -Force
    $backedUp = $true
    Write-Log "Backed up $targetExe -> $backupExe"
}}

$updateOk = $false
$failReason = ""
try {{
    if ($isInstaller) {{
        Write-Log "Running silent Inno Setup installer..."
        $argList = @(
            '/VERYSILENT',
            '/SUPPRESSMSGBOXES',
            '/NORESTART',
            '/CLOSEAPPLICATIONS',
            "/DIR=$installDir"
        )
        $instProc = Start-Process -FilePath $assetPath -ArgumentList $argList -Wait -PassThru
        Write-Log "Installer exit code: $($instProc.ExitCode)"
        if ($instProc.ExitCode -ne 0) {{
            throw "安装程序退出码异常 ($($instProc.ExitCode))"
        }}
        if (-not (Test-ValidPe $targetExe)) {{
            throw "安装完成后未检测到有效的 lumaview.exe"
        }}
        $updateOk = $true
    }} else {{
        Write-Log "Extracting verified portable archive to $stageDir..."
        if (Test-Path -LiteralPath $stageDir) {{
            Remove-Item -LiteralPath $stageDir -Recurse -Force
        }}
        Expand-Archive -LiteralPath $assetPath -DestinationPath $stageDir -Force
        $newExe = Get-ChildItem -LiteralPath $stageDir -Filter 'lumaview.exe' -Recurse -File | Select-Object -First 1
        if (-not $newExe -or -not (Test-ValidPe $newExe.FullName)) {{
            throw "压缩包内缺少有效的 lumaview.exe"
        }}
        $replaced = $false
        for ($attempt = 1; $attempt -le 12; $attempt++) {{
            try {{
                Copy-Item -LiteralPath $newExe.FullName -Destination $targetExe -Force
                $replaced = $true
                break
            }} catch {{
                Write-Log "Replace attempt $attempt failed: $($_.Exception.Message)"
                Start-Sleep -Milliseconds 250
            }}
        }}
        if (-not $replaced -or -not (Test-ValidPe $targetExe)) {{
            throw "无法替换目标程序（文件仍被占用或无写权限）"
        }}
        $updateOk = $true
    }}

    # 3. Relaunch updated Aperturea & run short crash-guard health check
    if ($env:APERTUREA_UPDATER_SKIP_RELAUNCH -ne '1') {{
        $launched = Start-App $targetExe $relaunchArg
        Write-Log "Relaunched updated app pid=$($launched.Id)"
        Start-Sleep -Milliseconds 1500
        $launched.Refresh()
        if ($launched.HasExited -and $launched.ExitCode -ne 0) {{
            throw "新版本启动后异常退出 (ExitCode=$($launched.ExitCode))"
        }}
    }}
}} catch {{
    $updateOk = $false
    $failReason = $_.Exception.Message
    Write-Log "UPDATE FAILED: $failReason"
}}

if ($updateOk) {{
    Write-Log "Update succeeded; cleaning backup & temp files."
    if ($backedUp -and (Test-Path -LiteralPath $backupExe)) {{
        Remove-Item -LiteralPath $backupExe -Force -ErrorAction SilentlyContinue
    }}
}} else {{
    Write-Log "Rolling back to $backupExe..."
    if ($backedUp -and (Test-Path -LiteralPath $backupExe)) {{
        for ($r = 1; $r -le 8; $r++) {{
            try {{
                Copy-Item -LiteralPath $backupExe -Destination $targetExe -Force
                Remove-Item -LiteralPath $backupExe -Force -ErrorAction SilentlyContinue
                Write-Log "Rollback restored $targetExe"
                break
            }} catch {{
                Start-Sleep -Milliseconds 250
            }}
        }}
        if ($env:APERTUREA_UPDATER_SKIP_RELAUNCH -ne '1') {{
            try {{ Start-App $targetExe $relaunchArg | Out-Null }} catch {{}}
        }}
    }}
    Show-RollbackAlert $failReason
}}

if (Test-Path -LiteralPath $stageDir) {{
    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
}}
Remove-Item -LiteralPath $selfScript -Force -ErrorAction SilentlyContinue
"#
    )
}

/// Stages the rollback-safe updater helper script and spawns it detached (`CREATE_NO_WINDOW`).
/// Caller should immediately exit the current app (`cx.quit()`) after this returns `Ok(())`.
#[cfg(windows)]
pub fn spawn_in_place_update(req: &InPlaceUpdateRequest) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if !req.asset_path.is_file() {
        return Err(format!("更新文件不存在: {}", req.asset_path.display()));
    }
    let script_path =
        std::env::temp_dir().join(format!("aperturea-apply-update-{}.ps1", req.current_pid));
    let script = build_in_place_updater_script(req, &script_path);
    // Write UTF-8 with BOM so Windows PowerShell 5.1 cleanly parses Chinese paths & messages!
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&script_path, bytes)
        .map_err(|e| format!("写入更新辅助脚本失败: {e}"))?;

    std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("启动更新辅助进程失败: {e}"))?;

    Ok(())
}

#[cfg(not(windows))]
pub fn spawn_in_place_update(_req: &InPlaceUpdateRequest) -> Result<(), String> {
    Err("当前平台不支持原地更新".into())
}

/// Return the official asset URL followed by live-verified public proxy candidates.
///
/// API URLs and arbitrary third-party URLs are deliberately left untouched.
pub fn release_download_candidates(url: &str) -> Vec<String> {
    let Some(rest) = url.strip_prefix("https://github.com/") else {
        return vec![url.to_string()];
    };
    if !rest.contains("/releases/download/") {
        return vec![url.to_string()];
    }

    let mut out = Vec::with_capacity(PUBLIC_RELEASE_PROXIES.len() + 1);
    out.push(url.to_string());
    for prefix in PUBLIC_RELEASE_PROXIES {
        out.push(format!("{prefix}{url}"));
    }
    out
}

/// Human-readable warning shown when the app falls back to a public proxy.
pub const MIRROR_WARNING_ZH: &str =
    "正在尝试 GitHub Release 加速节点。节点为第三方服务，下载完成后必须通过 SHA256 校验。";

#[cfg(test)]
mod tests {
    use super::{
        InPlaceUpdateRequest, InstallMode, LatestRelease, ReleaseAsset,
        build_in_place_updater_script, detect_install_mode, download_verified_asset_with,
        is_newer_version, parse_latest_release_json, parse_sha256sums_manifest,
        parse_tag_from_release_location, parse_workspace_version_from_cargo_toml,
        preferred_asset_for_mode, release_download_candidates,
    };
    use sha2::{Digest, Sha256};

    #[test]
    fn parses_release_assets_and_sha256_digest() {
        let release = parse_latest_release_json(
            r#"{"tag_name":"v0.0.2","name":"Aperturea 0.0.2","html_url":"https://github.com/lingluandf/aperturea/releases/tag/v0.0.2","assets":[{"name":"Aperturea.zip","browser_download_url":"https://github.com/lingluandf/aperturea/releases/download/v0.0.2/Aperturea.zip","size":42,"digest":"sha256:abc"}]}"#,
        )
        .unwrap();
        assert_eq!(release.tag, "v0.0.2");
        assert_eq!(release.assets[0].sha256.as_deref(), Some("abc"));
        assert_eq!(release.assets[0].size, 42);
    }

    #[test]
    fn parses_redirect_location_and_sha256sums_manifest() {
        assert_eq!(
            parse_tag_from_release_location(
                "https://github.com/lingluandf/aperturea/releases/tag/v1.5.0"
            )
            .as_deref(),
            Some("v1.5.0")
        );
        assert_eq!(
            parse_tag_from_release_location("https://github.com/lingluandf/aperturea/releases"),
            None
        );

        let sums = "\
5e8973539092b17f23bbb89e1423df7884dc6c467e382aefb1dfdb7925cb09d7  Aperturea-1.5.0-Portable-x64.zip\n\
c9737cbe9727fa787be2e538e984ab13274f920179ade86f3d961269b4a52843  Aperturea-1.5.0-Setup-x64.exe\n";
        let rel = parse_sha256sums_manifest("v1.5.0", sums).unwrap();
        assert_eq!(rel.tag, "v1.5.0");
        assert_eq!(rel.assets.len(), 2);
        assert_eq!(
            preferred_asset_for_mode(&rel, InstallMode::Installer)
                .unwrap()
                .name,
            "Aperturea-1.5.0-Setup-x64.exe"
        );
        assert_eq!(
            preferred_asset_for_mode(&rel, InstallMode::Portable)
                .unwrap()
                .name,
            "Aperturea-1.5.0-Portable-x64.zip"
        );
    }

    #[test]
    fn parses_workspace_version_from_cargo_toml() {
        let toml = "[workspace]\nmembers = [\"a\"]\n[workspace.package]\nversion = \"1.5.0\"\nedition = \"2024\"\n";
        assert_eq!(
            parse_workspace_version_from_cargo_toml(toml).as_deref(),
            Some("1.5.0")
        );
    }

    #[test]
    fn detects_installer_vs_portable_mode() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("lumaview.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        assert_eq!(detect_install_mode(&exe), InstallMode::Portable);

        std::fs::write(dir.path().join("unins000.exe"), b"MZ").unwrap();
        assert_eq!(detect_install_mode(&exe), InstallMode::Installer);
    }

    #[test]
    fn compares_semver_tags_without_false_upgrade() {
        assert!(is_newer_version("1.0.0", "v1.5.0"));
        assert!(!is_newer_version("1.5.0", "v1.5.0"));
        assert!(!is_newer_version("1.5.1", "v1.5.0"));
    }

    #[test]
    fn release_asset_gets_official_then_verified_proxy_candidates() {
        let urls = release_download_candidates(
            "https://github.com/lingluandf/aperturea/releases/download/v1.5.0/Aperturea.zip",
        );
        assert_eq!(urls.len(), 5);
        assert_eq!(
            urls[0],
            "https://github.com/lingluandf/aperturea/releases/download/v1.5.0/Aperturea.zip"
        );
        assert!(urls[1].starts_with("https://cdn.gh-proxy.org/https://github.com/"));
        assert!(urls[2].starts_with("https://gh-proxy.com/https://github.com/"));
        assert!(urls[3].starts_with("https://edgeone.gh-proxy.org/https://github.com/"));
        assert!(urls[4].starts_with("https://gh-proxy.org/https://github.com/"));
    }

    #[test]
    fn api_and_raw_urls_are_never_sent_to_public_proxies() {
        for url in [
            "https://api.github.com/repos/lingluandf/aperturea/releases/latest",
            "https://raw.githubusercontent.com/lingluandf/aperturea/master/README.md",
            "https://example.com/releases/download/v1/file.zip",
        ] {
            assert_eq!(release_download_candidates(url), vec![url.to_string()]);
        }
    }

    #[test]
    fn builds_rollback_safe_updater_script_quoting_paths() {
        let dir = tempfile::tempdir().unwrap();
        let req = InPlaceUpdateRequest {
            asset_path: dir.path().join("Aperturea-1.5.0-Setup-x64.exe"),
            asset_is_installer: true,
            current_exe: dir.path().join("LumaView 图片查看器").join("lumaview.exe"),
            current_pid: 4242,
            relaunch_arg: Some(dir.path().join("photo's folder")),
        };
        let script = build_in_place_updater_script(&req, &dir.path().join("apply.ps1"));
        assert!(script.contains("/VERYSILENT"));
        assert!(script.contains("$backupExe = \"$targetExe.bak\""));
        assert!(script.contains("photo''s folder"));
        assert!(script.contains("Rolling back"));
    }

    #[cfg(windows)]
    #[test]
    fn simulated_release_falls_back_to_mirror_and_verifies_progress() {
        let bytes = b"simulated Aperturea 1.5.0 installer";
        let digest = format!("{:x}", Sha256::digest(bytes));
        let asset = ReleaseAsset {
            name: "Aperturea-1.5.0-Setup-x64.exe".into(),
            download_url: "https://github.com/lingluandf/aperturea/releases/download/v1.5.0/Aperturea-1.5.0-Setup-x64.exe".into(),
            size: bytes.len() as u64,
            sha256: Some(digest),
        };
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join(&asset.name);
        let mut progress = Vec::new();
        let source = download_verified_asset_with(
            &asset,
            &dest,
            &mut |done, total| progress.push((done, total)),
            |url, path, callback| {
                if url == asset.download_url {
                    return Err("simulated official endpoint failure".into());
                }
                std::fs::write(path, bytes).unwrap();
                callback(bytes.len() as u64, Some(bytes.len() as u64));
                Ok(())
            },
        )
        .unwrap();
        assert!(source.starts_with("https://cdn.gh-proxy.org/"));
        assert_eq!(std::fs::read(dest).unwrap(), bytes);
        assert_eq!(
            progress,
            vec![(bytes.len() as u64, Some(bytes.len() as u64))]
        );
    }

    #[cfg(windows)]
    #[test]
    fn simulated_release_rejects_bad_sha256_after_all_sources() {
        let asset = ReleaseAsset {
            name: "Aperturea-1.5.0-Setup-x64.exe".into(),
            download_url: "https://github.com/lingluandf/aperturea/releases/download/v1.5.0/Aperturea-1.5.0-Setup-x64.exe".into(),
            size: 3,
            sha256: Some("0000000000000000000000000000000000000000000000000000000000000000".into()),
        };
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join(&asset.name);
        let result = download_verified_asset_with(&asset, &dest, &mut |_, _| {}, |_, path, _| {
            std::fs::write(path, b"bad").unwrap();
            Ok(())
        });
        assert!(result.unwrap_err().contains("SHA256 不匹配"));
        assert!(!dest.exists());
    }

    #[test]
    fn preferred_asset_falls_back_when_mode_specific_missing() {
        let rel = LatestRelease {
            tag: "v1.5.0".into(),
            title: "Aperturea v1.5.0".into(),
            html_url: String::new(),
            assets: vec![ReleaseAsset {
                name: "Aperturea-1.5.0-Portable-x64.zip".into(),
                download_url: String::new(),
                size: 1,
                sha256: Some("a".into()),
            }],
        };
        assert_eq!(
            preferred_asset_for_mode(&rel, InstallMode::Installer)
                .unwrap()
                .name,
            "Aperturea-1.5.0-Portable-x64.zip"
        );
    }

    #[cfg(windows)]
    #[test]
    fn real_updater_script_rolls_back_on_corrupt_archive() {
        let dir = tempfile::tempdir().unwrap();
        let target_exe = dir.path().join("lumaview.exe");
        let mut original = vec![0x4Du8, 0x5A];
        original.extend(vec![0xAB; 70_000]);
        std::fs::write(&target_exe, &original).unwrap();

        let bad_zip = dir.path().join("corrupt.zip");
        std::fs::write(&bad_zip, b"not-a-valid-zip").unwrap();

        let script_path = dir.path().join("apply_rollback.ps1");
        let req = InPlaceUpdateRequest {
            asset_path: bad_zip,
            asset_is_installer: false,
            current_exe: target_exe.clone(),
            current_pid: 999_999, // non-existent PID so script proceeds immediately
            relaunch_arg: None,
        };
        let script = build_in_place_updater_script(&req, &script_path);
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(script.as_bytes());
        std::fs::write(&script_path, bytes).unwrap();

        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path)
            .env("APERTUREA_UPDATER_NO_UI", "1")
            .env("APERTUREA_UPDATER_SKIP_RELAUNCH", "1")
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            std::fs::read(&target_exe).unwrap(),
            original,
            "original binary must be intact after rollback"
        );
        assert!(
            !dir.path().join("lumaview.exe.bak").exists(),
            ".bak must be cleaned up after rollback"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "live network test against published GitHub Release"]
    fn live_github_fetch_download_verify_and_portable_hotswap() {
        let rel = super::fetch_latest_release().expect("live fetch_latest_release must succeed");
        assert!(
            rel.tag.starts_with('v'),
            "expected semver tag, got {}",
            rel.tag
        );
        let portable = preferred_asset_for_mode(&rel, InstallMode::Portable)
            .expect("live release must expose Portable-x64.zip");
        assert!(
            portable.sha256.is_some(),
            "live release asset must carry SHA256 digest"
        );

        let dir = tempfile::tempdir().unwrap();
        let downloaded = dir.path().join(&portable.name);
        let mut progress_ticks = 0usize;
        let source = super::download_verified_asset(&portable, &downloaded, |done, _| {
            if done > 0 {
                progress_ticks += 1;
            }
        })
        .expect("live download + SHA256 verification must pass");
        assert!(progress_ticks > 0);
        assert!(downloaded.is_file());
        eprintln!("LIVE_DOWNLOAD_OK tag={} source={source}", rel.tag);

        // Execute real portable hot-swap script against a dummy old lumaview.exe in tempdir
        let target_exe = dir.path().join("lumaview.exe");
        let mut old_bytes = vec![0x4Du8, 0x5A];
        old_bytes.extend(vec![0x11; 70_000]);
        std::fs::write(&target_exe, &old_bytes).unwrap();

        let script_path = dir.path().join("apply_hotswap.ps1");
        let req = InPlaceUpdateRequest {
            asset_path: downloaded,
            asset_is_installer: false,
            current_exe: target_exe.clone(),
            current_pid: 999_999,
            relaunch_arg: None,
        };
        let script = build_in_place_updater_script(&req, &script_path);
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(script.as_bytes());
        std::fs::write(&script_path, bytes).unwrap();

        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_path)
            .env("APERTUREA_UPDATER_NO_UI", "1")
            .env("APERTUREA_UPDATER_SKIP_RELAUNCH", "1")
            .status()
            .unwrap();
        assert!(status.success());
        let new_bytes = std::fs::read(&target_exe).unwrap();
        assert!(
            new_bytes.len() > 1_000_000 && new_bytes.starts_with(b"MZ"),
            "hot-swapped binary must be real >1MB PE executable"
        );
        assert!(!dir.path().join("lumaview.exe.bak").exists());
        eprintln!("LIVE_HOTSWAP_OK replaced_size={}", new_bytes.len());
    }
}
