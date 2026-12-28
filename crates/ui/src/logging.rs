//! Rolling file logger (`%LOCALAPPDATA%\LumaView\logs\lumaview.log`) and crash panic hook.
//! Zero extra crate dependencies: layers on top of `env_logger`, `log`, and `parking_lot`.

use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, Log, Metadata, Record};
use parking_lot::Mutex;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ROTATED_FILES: usize = 5;
const ACTIVE_LOG_NAME: &str = "lumaview.log";
const CRASH_LOG_NAME: &str = "crash-last.log";

struct FileAndStderrLogger {
    stderr_logger: env_logger::Logger,
    file: Mutex<Option<File>>,
    log_dir: PathBuf,
    max_bytes: u64,
    max_backups: usize,
    written_bytes: AtomicU64,
}

impl FileAndStderrLogger {
    fn new(
        stderr_logger: env_logger::Logger,
        log_dir: PathBuf,
        max_bytes: u64,
        max_backups: usize,
    ) -> Self {
        let _ = fs::create_dir_all(&log_dir);
        rotate_logs_if_needed(&log_dir, max_bytes, max_backups);
        let active_path = log_dir.join(ACTIVE_LOG_NAME);
        let initial_len = fs::metadata(&active_path).map(|m| m.len()).unwrap_or(0);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&active_path)
            .ok();

        Self {
            stderr_logger,
            file: Mutex::new(file),
            log_dir,
            max_bytes,
            max_backups,
            written_bytes: AtomicU64::new(initial_len),
        }
    }

    fn write_file_line(&self, line: &str, force_flush: bool) {
        let mut guard = self.file.lock();
        if let Some(file) = guard.as_mut()
            && file.write_all(line.as_bytes()).is_ok()
        {
            if force_flush {
                let _ = file.flush();
            }
            let total = self
                .written_bytes
                .fetch_add(line.len() as u64, Ordering::Relaxed)
                + line.len() as u64;
            if total >= self.max_bytes {
                let _ = file.flush();
                *guard = None;
                rotate_logs_if_needed(&self.log_dir, self.max_bytes, self.max_backups);
                let reopened = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.log_dir.join(ACTIVE_LOG_NAME))
                    .ok();
                *guard = reopened;
                self.written_bytes.store(0, Ordering::Relaxed);
            }
        }
    }
}

impl Log for FileAndStderrLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.stderr_logger.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.stderr_logger.log(record);

        let ts = format_utc_timestamp(SystemTime::now());
        let line = format!(
            "[{} {:<5} {}] {}\n",
            ts,
            record.level(),
            record.target(),
            record.args()
        );
        let force_flush = matches!(record.level(), Level::Error | Level::Warn);
        self.write_file_line(&line, force_flush);
    }

    fn flush(&self) {
        self.stderr_logger.flush();
        if let Some(file) = self.file.lock().as_mut() {
            let _ = file.flush();
        }
    }
}

/// Initializes rolling file + stderr logging and installs a panic hook that writes
/// crash diagnostics to `lumaview.log` and `crash-last.log`.
pub fn init_logging(log_dir: PathBuf) {
    let stderr_logger =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build();
    let max_level = stderr_logger.filter();

    let logger = FileAndStderrLogger::new(
        stderr_logger,
        log_dir.clone(),
        MAX_LOG_BYTES,
        MAX_ROTATED_FILES,
    );
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(max_level);
    }

    install_panic_hook(log_dir);
}

fn install_panic_hook(log_dir: PathBuf) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let ts = format_utc_timestamp(SystemTime::now());
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        let backtrace = Backtrace::force_capture();

        let report = format!(
            "=== LUMAVIEW PANIC ({ts}) ===\nversion: {}\nthread: {thread_name}\nlocation: {location}\nmessage: {payload}\nbacktrace:\n{backtrace}\n=== END PANIC ===\n",
            env!("CARGO_PKG_VERSION"),
        );

        let _ = fs::create_dir_all(&log_dir);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join(ACTIVE_LOG_NAME))
        {
            let _ = f.write_all(report.as_bytes());
            let _ = f.flush();
        }
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(log_dir.join(CRASH_LOG_NAME))
        {
            let _ = f.write_all(report.as_bytes());
            let _ = f.flush();
        }

        prev_hook(info);
    }));
}

fn rotated_path(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("lumaview.{index}.log"))
}

pub(crate) fn rotate_logs_if_needed(dir: &Path, max_bytes: u64, max_backups: usize) {
    let active = dir.join(ACTIVE_LOG_NAME);
    let needs_rotate = fs::metadata(&active)
        .map(|m| m.len() >= max_bytes)
        .unwrap_or(false);
    if !needs_rotate {
        return;
    }

    if max_backups == 0 {
        let _ = fs::remove_file(&active);
        return;
    }

    let oldest = rotated_path(dir, max_backups);
    if oldest.exists() {
        let _ = fs::remove_file(&oldest);
    }
    for i in (1..max_backups).rev() {
        let src = rotated_path(dir, i);
        if src.exists() {
            let _ = fs::rename(&src, rotated_path(dir, i + 1));
        }
    }
    let _ = fs::rename(&active, rotated_path(dir, 1));
}

pub(crate) fn format_utc_timestamp(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();

    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn utc_timestamp_formats_known_epochs() {
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH),
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH + Duration::new(1_704_067_200, 123_000_000)),
            "2024-01-01T00:00:00.123Z"
        );
    }

    #[test]
    fn rotate_logs_respects_backup_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let active = dir.path().join(ACTIVE_LOG_NAME);

        for round in 1..=5 {
            fs::write(&active, format!("round-{round}-payload")).expect("write");
            rotate_logs_if_needed(dir.path(), 5, 3);
        }

        assert!(!active.exists());
        assert_eq!(
            fs::read_to_string(rotated_path(dir.path(), 1)).unwrap(),
            "round-5-payload"
        );
        assert_eq!(
            fs::read_to_string(rotated_path(dir.path(), 2)).unwrap(),
            "round-4-payload"
        );
        assert_eq!(
            fs::read_to_string(rotated_path(dir.path(), 3)).unwrap(),
            "round-3-payload"
        );
        assert!(!rotated_path(dir.path(), 4).exists());
    }
}
