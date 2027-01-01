//! Background GitHub Release check used by the startup reminder.

use lumaview_platform_win::update::{fetch_latest_release, is_newer_version};

pub fn should_check_on_start(smoke_exit_ms: Option<u64>) -> bool {
    smoke_exit_ms.is_none()
}

pub fn check_latest_release() -> Result<lumaview_platform_win::update::LatestRelease, String> {
    fetch_latest_release()
}

pub fn is_available(current: &str, latest: &str) -> bool {
    is_newer_version(current, latest)
}

#[cfg(test)]
mod tests {
    use super::{is_available, should_check_on_start};

    #[test]
    fn startup_check_skips_smoke_runs() {
        assert!(should_check_on_start(None));
        assert!(!should_check_on_start(Some(1000)));
    }

    #[test]
    fn update_banner_only_appears_for_newer_release() {
        assert!(is_available("0.0.1", "v0.0.2"));
        assert!(!is_available("0.0.2", "v0.0.2"));
    }
}
