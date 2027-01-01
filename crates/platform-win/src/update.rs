//! GitHub Release download candidates.
//!
//! The GitHub API remains the canonical update manifest source. Public Chinese
//! proxy services are only considered for release asset downloads because many
//! of them do not proxy `api.github.com` reliably. Every downloaded asset must
//! still pass the SHA256 value published by the release before installation.

const PUBLIC_RELEASE_PROXIES: [&str; 3] = [
    "https://gh-proxy.com/",
    "https://ghfast.top/",
    "https://ghproxy.net/",
];

pub const APERTUREA_REPOSITORY: &str = "lingluandf/aperturea";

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
    let release: ApiRelease = serde_json::from_str(body).map_err(|e| format!("Release JSON 无效: {e}"))?;
    let assets = release
        .assets
        .into_iter()
        .map(|asset| ReleaseAsset {
            name: asset.name,
            download_url: asset.browser_download_url,
            size: asset.size,
            sha256: asset.digest.and_then(|d| d.strip_prefix("sha256:").map(str::to_owned)),
        })
        .collect();
    Ok(LatestRelease {
        tag: release.tag_name,
        title: release.name.unwrap_or_default(),
        html_url: release.html_url,
        assets,
    })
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
pub fn fetch_latest_release() -> Result<LatestRelease, String> {
    let path = std::env::temp_dir().join(format!("aperturea-release-{}.json", std::process::id()));
    let url = format!("https://api.github.com/repos/{APERTUREA_REPOSITORY}/releases/latest");
    crate::http::download_file(&url, &path, 20_000, |_, _| {})
        .map_err(|e| format!("GitHub Release 检查失败: {e}"))?;
    let body = std::fs::read_to_string(&path).map_err(|e| format!("读取 Release 清单失败: {e}"))?;
    let _ = std::fs::remove_file(&path);
    parse_latest_release_json(&body)
}

#[cfg(not(windows))]
pub fn fetch_latest_release() -> Result<LatestRelease, String> {
    Err("当前平台不支持 GitHub Release 检查".into())
}

#[cfg(windows)]
pub fn download_verified_asset(
    asset: &ReleaseAsset,
    dest: &std::path::Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String, String> {
    let expected = asset
        .sha256
        .as_deref()
        .ok_or_else(|| "Release 缺少 SHA256 digest，已停止更新".to_string())?;
    let mut last_error = String::new();
    for url in release_download_candidates(&asset.download_url) {
        if let Err(err) = crate::http::download_file(&url, dest, 300_000, &mut on_progress) {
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
    _dest: &std::path::Path,
    _on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String, String> {
    Err("当前平台不支持 Release 下载".into())
}

/// Return the official asset URL followed by optional public proxy candidates.
///
/// API URLs, raw URLs, and arbitrary third-party URLs are deliberately left
/// untouched. Proxying is restricted to GitHub release assets so a future
/// updater cannot accidentally send API requests through a shared proxy.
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
    use super::{is_newer_version, parse_latest_release_json, release_download_candidates};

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
    fn compares_semver_tags_without_false_upgrade() {
        assert!(is_newer_version("0.0.1", "v0.0.2"));
        assert!(!is_newer_version("0.0.2", "v0.0.2"));
        assert!(!is_newer_version("0.0.3", "v0.0.2"));
    }

    #[test]
    fn release_asset_gets_official_then_proxy_candidates() {
        let urls = release_download_candidates(
            "https://github.com/lingluandf/aperturea/releases/download/v0.0.1/Aperturea.zip",
        );
        assert_eq!(urls.len(), 4);
        assert_eq!(urls[0], "https://github.com/lingluandf/aperturea/releases/download/v0.0.1/Aperturea.zip");
        assert!(urls[1].starts_with("https://gh-proxy.com/https://github.com/"));
        assert!(urls[2].starts_with("https://ghfast.top/https://github.com/"));
        assert!(urls[3].starts_with("https://ghproxy.net/https://github.com/"));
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
}
