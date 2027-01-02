//! Media capability registry, cached FFprobe metadata inspection, zero-PNG raw BGRA
//! frame extraction, and persistent streaming video/audio playback (`player`).

pub mod audio;
pub mod player;

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use player::{VideoPlayer, VideoPlayerEvent, VideoState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoContainer {
    Mp4,
    Mov,
    Matroska,
    WebM,
    Avi,
    MpegTs,
    MpegPs,
    ThreeGp,
    Ogg,
    Mxf,
    Asf,
    Flash,
    Braw,
    Redcode,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vp9,
    Vp8,
    Mpeg2,
    Mpeg4,
    ProRes,
    DnxHd,
    DnxHr,
    CineForm,
    Theora,
    Braw,
    Redcode,
    Vc1,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFormatInfo {
    pub ext: &'static str,
    pub label: &'static str,
    pub container: VideoContainer,
}

pub const VIDEO_FORMATS: &[VideoFormatInfo] = &[
    VideoFormatInfo { ext: "mp4", label: "MP4", container: VideoContainer::Mp4 },
    VideoFormatInfo { ext: "m4v", label: "M4V", container: VideoContainer::Mp4 },
    VideoFormatInfo { ext: "mov", label: "MOV", container: VideoContainer::Mov },
    VideoFormatInfo { ext: "qt", label: "QuickTime", container: VideoContainer::Mov },
    VideoFormatInfo { ext: "mkv", label: "MKV", container: VideoContainer::Matroska },
    VideoFormatInfo { ext: "webm", label: "WebM", container: VideoContainer::WebM },
    VideoFormatInfo { ext: "avi", label: "AVI", container: VideoContainer::Avi },
    VideoFormatInfo { ext: "ts", label: "MPEG-TS", container: VideoContainer::MpegTs },
    VideoFormatInfo { ext: "mts", label: "MTS", container: VideoContainer::MpegTs },
    VideoFormatInfo { ext: "m2ts", label: "M2TS", container: VideoContainer::MpegTs },
    VideoFormatInfo { ext: "m2t", label: "M2T", container: VideoContainer::MpegTs },
    VideoFormatInfo { ext: "mpg", label: "MPEG", container: VideoContainer::MpegPs },
    VideoFormatInfo { ext: "mpeg", label: "MPEG", container: VideoContainer::MpegPs },
    VideoFormatInfo { ext: "vob", label: "VOB", container: VideoContainer::MpegPs },
    VideoFormatInfo { ext: "3gp", label: "3GP", container: VideoContainer::ThreeGp },
    VideoFormatInfo { ext: "3g2", label: "3G2", container: VideoContainer::ThreeGp },
    VideoFormatInfo { ext: "ogv", label: "OGV", container: VideoContainer::Ogg },
    VideoFormatInfo { ext: "mxf", label: "MXF", container: VideoContainer::Mxf },
    VideoFormatInfo { ext: "wmv", label: "WMV", container: VideoContainer::Asf },
    VideoFormatInfo { ext: "asf", label: "ASF", container: VideoContainer::Asf },
    VideoFormatInfo { ext: "flv", label: "FLV", container: VideoContainer::Flash },
    VideoFormatInfo { ext: "f4v", label: "F4V", container: VideoContainer::Flash },
    VideoFormatInfo { ext: "braw", label: "BRAW", container: VideoContainer::Braw },
    VideoFormatInfo { ext: "r3d", label: "R3D", container: VideoContainer::Redcode },
];

pub const VIDEO_CODECS: &[(&str, VideoCodec)] = &[
    ("h264", VideoCodec::H264),
    ("avc1", VideoCodec::H264),
    ("hevc", VideoCodec::Hevc),
    ("h265", VideoCodec::Hevc),
    ("hev1", VideoCodec::Hevc),
    ("av01", VideoCodec::Av1),
    ("av1", VideoCodec::Av1),
    ("vp9", VideoCodec::Vp9),
    ("vp8", VideoCodec::Vp8),
    ("mpeg2video", VideoCodec::Mpeg2),
    ("mpeg4", VideoCodec::Mpeg4),
    ("prores", VideoCodec::ProRes),
    ("dnxhd", VideoCodec::DnxHd),
    ("dnxhr", VideoCodec::DnxHr),
    ("cfhd", VideoCodec::CineForm),
    ("theora", VideoCodec::Theora),
    ("braw", VideoCodec::Braw),
    ("redcode", VideoCodec::Redcode),
    ("vc1", VideoCodec::Vc1),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoProbeInfo {
    pub container: VideoContainer,
    pub codec: VideoCodec,
    pub codec_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub rotation: i32,
    pub fps: f64,
    pub duration_ms: Option<u64>,
    pub video_streams: u32,
    pub audio_streams: u32,
}

impl VideoProbeInfo {
    /// Returns display dimensions after accounting for container/stream rotation metadata (90°/270°).
    pub fn effective_dimensions(&self) -> Option<(u32, u32)> {
        let (w, h) = (self.width?, self.height?);
        if w == 0 || h == 0 {
            return None;
        }
        if self.rotation.rem_euclid(180) == 90 {
            Some((h, w))
        } else {
            Some((w, h))
        }
    }

    /// Computes proportional output dimensions bounded by `max_edge` and rounded to even integers `>= 2`.
    pub fn scaled_even_dimensions(&self, max_edge: u32) -> Option<(u32, u32)> {
        let (eff_w, eff_h) = self.effective_dimensions()?;
        let longest = eff_w.max(eff_h);
        let (raw_w, raw_h) = if max_edge > 0 && longest > max_edge {
            let scale = max_edge as f64 / longest as f64;
            (
                ((eff_w as f64) * scale).round() as u32,
                ((eff_h as f64) * scale).round() as u32,
            )
        } else {
            (eff_w, eff_h)
        };
        let even_w = ((raw_w.max(2) + 1) & !1).max(2);
        let even_h = ((raw_h.max(2) + 1) & !1).max(2);
        Some((even_w, even_h))
    }
}

#[derive(Clone, Debug)]
pub struct RawVideoFrame {
    pub width: u32,
    pub height: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub timestamp_ms: u64,
    pub bgra: Arc<Vec<u8>>,
}

#[derive(Clone, Debug, Error)]
pub enum ProbeError {
    #[error("媒体解码工具 (ffmpeg/ffprobe) 不可用")]
    ToolUnavailable,
    #[error("媒体工具执行失败: {0}")]
    CommandFailed(String),
    #[error("无法解析 ffprobe 输出: {0}")]
    InvalidOutput(String),
}

struct ProbeCache {
    entries: HashMap<ProbeKey, VideoProbeInfo>,
    order: VecDeque<ProbeKey>,
}

type ProbeKey = (PathBuf, u64, u64);
type ProbeFlight = Arc<OnceLock<Result<VideoProbeInfo, ProbeError>>>;

static PROBE_CACHE: OnceLock<Mutex<ProbeCache>> = OnceLock::new();
static PROBE_INFLIGHT: OnceLock<Mutex<HashMap<ProbeKey, ProbeFlight>>> = OnceLock::new();

fn probe_cache() -> &'static Mutex<ProbeCache> {
    PROBE_CACHE.get_or_init(|| {
        Mutex::new(ProbeCache {
            entries: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

fn probe_inflight() -> &'static Mutex<HashMap<ProbeKey, ProbeFlight>> {
    PROBE_INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_version_key(path: &Path) -> (PathBuf, u64, u64) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos().min(u64::MAX as u128) as u64);
            (path.to_path_buf(), m.len(), mtime)
        }
        Err(_) => (path.to_path_buf(), 0, 0),
    }
}

pub fn get_cached_probe(path: &Path) -> Option<VideoProbeInfo> {
    let key = file_version_key(path);
    probe_cache().lock().entries.get(&key).cloned()
}

pub fn probe_cached(path: &Path) -> Result<VideoProbeInfo, ProbeError> {
    let key = file_version_key(path);
    if let Some(hit) = probe_cache().lock().entries.get(&key).cloned() {
        return Ok(hit);
    }

    // Coalesce concurrent first opens of the same file. The poster, stream setup and
    // scrub-strip worker can all ask for probe data at once, so only one ffprobe process
    // should touch a cold file while the other callers wait on the same result.
    let flight = {
        let mut inflight = probe_inflight().lock();
        inflight
            .entry(key.clone())
            .or_insert_with(|| Arc::new(OnceLock::new()))
            .clone()
    };
    let result = flight.get_or_init(|| probe_with_ffprobe(path)).clone();

    if let Ok(info) = &result {
        let mut cache = probe_cache().lock();
        if !cache.entries.contains_key(&key) {
            cache.order.push_back(key.clone());
            if cache.order.len() > 512
                && let Some(oldest) = cache.order.pop_front()
            {
                cache.entries.remove(&oldest);
            }
        }
        cache.entries.insert(key.clone(), info.clone());
    }
    probe_inflight().lock().remove(&key);
    result
}

pub(crate) fn resolve_tool(name: &str) -> Option<PathBuf> {
    static FFMPEG: OnceLock<Option<PathBuf>> = OnceLock::new();
    static FFPROBE: OnceLock<Option<PathBuf>> = OnceLock::new();
    let cache = if name == "ffmpeg" { &FFMPEG } else { &FFPROBE };
    if let Some(path) = cache.get() {
        return path.clone();
    }
    let resolved = resolve_tool_uncached(name);
    let _ = cache.set(resolved.clone());
    resolved
}

fn resolve_tool_uncached(name: &str) -> Option<PathBuf> {
    let env_name = if name == "ffmpeg" {
        "LUMAVIEW_FFMPEG"
    } else {
        "LUMAVIEW_FFPROBE"
    };
    if let Ok(path) = std::env::var(env_name) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let bundled = dir.join(format!("{name}.exe"));
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    let candidate = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    if let Some(path) = std::env::var_os("PATH")
        && let Some(found) = std::env::split_paths(&path)
            .map(|dir| dir.join(&candidate))
            .find(|path| path.is_file())
    {
        return Some(found);
    }
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Microsoft\\WinGet\\Packages"));
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(program_files));
    }
    roots
        .into_iter()
        .find_map(|root| find_tool_in_tree(&root, &candidate, 4))
}

fn find_tool_in_tree(root: &PathBuf, candidate: &str, depth: u8) -> Option<PathBuf> {
    if depth == 0 || !root.is_dir() {
        return None;
    }
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .is_some_and(|file| file.eq_ignore_ascii_case(candidate))
        {
            return Some(path);
        }
        if path.is_dir()
            && let Some(found) = find_tool_in_tree(&path, candidate, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

pub(crate) fn hide_console_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
}

/// Ultra-fast nearest-keyframe raw BGRA extractor used as a fallback during active dragging
/// before the background timeline scrub strip finishes warming.
pub fn extract_video_frame_bgra_fast(
    path: &Path,
    timestamp_ms: u64,
    max_edge: u32,
) -> Result<RawVideoFrame, ProbeError> {
    let probe = probe_cached(path)?;
    let (orig_w, orig_h) = probe
        .effective_dimensions()
        .ok_or_else(|| ProbeError::InvalidOutput("视频缺少有效宽高".into()))?;
    let (out_w, out_h) = probe
        .scaled_even_dimensions(max_edge)
        .ok_or_else(|| ProbeError::InvalidOutput("无法计算缩放尺寸".into()))?;
    let Some(ffmpeg) = resolve_tool("ffmpeg") else {
        return Err(ProbeError::ToolUnavailable);
    };

    let clamped_ms = match probe.duration_ms {
        Some(dur) if dur > 50 => timestamp_ms.min(dur - 50),
        Some(dur) => timestamp_ms.min(dur),
        None => timestamp_ms,
    };
    let frame_bytes = (out_w as usize) * (out_h as usize) * 4;
    let filter = format!("scale={out_w}:{out_h}:flags=fast_bilinear,format=bgra");
    if let Ok(Some(bytes)) =
        run_single_bgra_extract(&ffmpeg, path, clamped_ms, &filter, frame_bytes, true, true)
    {
        return Ok(RawVideoFrame {
            width: out_w,
            height: out_h,
            orig_width: orig_w,
            orig_height: orig_h,
            timestamp_ms: clamped_ms,
            bgra: Arc::new(bytes),
        });
    }
    extract_video_frame_bgra(path, timestamp_ms, max_edge)
}

/// Fast zero-PNG single-frame raw BGRA extraction for video thumbnails, initial poster frames,
/// and paused timeline scrubbing. Tries O(1) input-side `-ss` seek first and automatically falls
/// back to output-side `-ss` if a short-GOP clip near EOF returns 0 bytes.
pub fn extract_video_frame_bgra(
    path: &Path,
    timestamp_ms: u64,
    max_edge: u32,
) -> Result<RawVideoFrame, ProbeError> {
    let probe = probe_cached(path)?;
    let (orig_w, orig_h) = probe
        .effective_dimensions()
        .ok_or_else(|| ProbeError::InvalidOutput("视频缺少有效宽高".into()))?;
    let (out_w, out_h) = probe
        .scaled_even_dimensions(max_edge)
        .ok_or_else(|| ProbeError::InvalidOutput("无法计算缩放尺寸".into()))?;
    let Some(ffmpeg) = resolve_tool("ffmpeg") else {
        return Err(ProbeError::ToolUnavailable);
    };

    let clamped_ms = match probe.duration_ms {
        Some(dur) if dur > 50 => timestamp_ms.min(dur - 50),
        Some(dur) => timestamp_ms.min(dur),
        None => timestamp_ms,
    };
    let frame_bytes = (out_w as usize) * (out_h as usize) * 4;
    let filter = format!("scale={out_w}:{out_h}:flags=bicubic,format=bgra");

    // Attempt 1: fast O(1) demuxer seek (`-ss` before `-i`)
    if let Ok(Some(bytes)) =
        run_single_bgra_extract(&ffmpeg, path, clamped_ms, &filter, frame_bytes, true, false)
    {
        return Ok(RawVideoFrame {
            width: out_w,
            height: out_h,
            orig_width: orig_w,
            orig_height: orig_h,
            timestamp_ms: clamped_ms,
            bgra: Arc::new(bytes),
        });
    }

    // Attempt 2: accurate post-input seek (`-ss` after `-i`) for ultra-short GOP clips
    match run_single_bgra_extract(&ffmpeg, path, clamped_ms, &filter, frame_bytes, false, false)? {
        Some(bytes) => Ok(RawVideoFrame {
            width: out_w,
            height: out_h,
            orig_width: orig_w,
            orig_height: orig_h,
            timestamp_ms: clamped_ms,
            bgra: Arc::new(bytes),
        }),
        None => {
            // Final safety fallback to t=0ms if requested timestamp is past last decodable packet
            if clamped_ms > 0
                && let Ok(Some(bytes)) =
                    run_single_bgra_extract(&ffmpeg, path, 0, &filter, frame_bytes, false, false)
            {
                return Ok(RawVideoFrame {
                    width: out_w,
                    height: out_h,
                    orig_width: orig_w,
                    orig_height: orig_h,
                    timestamp_ms: clamped_ms,
                    bgra: Arc::new(bytes),
                });
            }
            Err(ProbeError::CommandFailed("未能提取到有效视频帧".into()))
        }
    }
}

fn run_single_bgra_extract(
    ffmpeg: &Path,
    path: &Path,
    timestamp_ms: u64,
    filter: &str,
    frame_bytes: usize,
    fast_pre_seek: bool,
    noaccurate_seek: bool,
) -> Result<Option<Vec<u8>>, ProbeError> {
    let ts = format!("{:.3}", timestamp_ms as f64 / 1000.0);
    let mut cmd = Command::new(ffmpeg);
    hide_console_window(&mut cmd);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    if fast_pre_seek {
        if noaccurate_seek {
            cmd.arg("-noaccurate_seek");
        }
        cmd.args(["-ss", &ts, "-i"]).arg(path);
    } else {
        cmd.arg("-i").arg(path).args(["-ss", &ts]);
    }
    if noaccurate_seek {
        cmd.args(["-flags2", "fast"]);
    }
    let mut child = cmd
        .args([
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-dn",
            "-vf",
            filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| ProbeError::ToolUnavailable)?;

    let mut buf = vec![0u8; frame_bytes];
    let mut total = 0usize;
    if let Some(mut stdout) = child.stdout.take() {
        while total < frame_bytes {
            match stdout.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => break,
            }
        }
    }
    let status = child.wait().map_err(|_| ProbeError::ToolUnavailable)?;
    if total == frame_bytes {
        Ok(Some(buf))
    } else if !status.success() {
        let mut stderr_msg = String::new();
        if let Some(mut err_pipe) = child.stderr.take() {
            let _ = err_pipe.read_to_string(&mut stderr_msg);
        }
        Err(ProbeError::CommandFailed(format!(
            "exit={:?}; {}",
            status.code(),
            stderr_msg.trim()
        )))
    } else {
        Ok(None)
    }
}

pub fn extract_video_frame_png(
    path: &Path,
    timestamp_ms: u64,
    max_edge: u32,
) -> Result<Vec<u8>, ProbeError> {
    let timestamp = format!("{:.3}", timestamp_ms as f64 / 1000.0);
    let scale = if max_edge == 0 {
        "scale=iw:ih".to_owned()
    } else {
        format!("scale='min({max_edge},iw)':-2")
    };
    let Some(ffmpeg) = resolve_tool("ffmpeg") else {
        return Err(ProbeError::ToolUnavailable);
    };
    let mut command = Command::new(ffmpeg);
    hide_console_window(&mut command);
    let output = command
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args([
            "-ss",
            &timestamp,
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-dn",
            "-vf",
            &scale,
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .output()
        .map_err(|_| ProbeError::ToolUnavailable)?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(ProbeError::CommandFailed(format!(
            "exit={:?}; {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

pub fn classify_extension(ext: &str) -> Option<VideoFormatInfo> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    VIDEO_FORMATS.iter().find(|item| item.ext == ext).copied()
}

pub fn classify_path(path: &Path) -> Option<VideoFormatInfo> {
    classify_extension(path.extension()?.to_str()?)
}

pub fn is_video_path(path: &Path) -> bool {
    classify_path(path).is_some()
}

pub fn supported_video_extensions() -> &'static [&'static str] {
    const EXTENSIONS: &[&str] = &[
        "mp4", "m4v", "mov", "qt", "mkv", "webm", "avi", "ts", "mts", "m2ts", "m2t",
        "mpg", "mpeg", "vob", "3gp", "3g2", "ogv", "mxf", "wmv", "asf", "flv", "f4v",
        "braw", "r3d",
    ];
    EXTENSIONS
}

pub fn codec_from_name(name: &str) -> VideoCodec {
    let lower = name.to_ascii_lowercase();
    VIDEO_CODECS
        .iter()
        .find(|(alias, _)| lower == *alias || lower.contains(alias))
        .map(|(_, codec)| *codec)
        .unwrap_or(VideoCodec::Unknown)
}

fn parse_rational_fps(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Some((num_s, den_s)) = s.split_once('/') {
        let num: f64 = num_s.parse().ok()?;
        let den: f64 = den_s.parse().ok()?;
        if num > 0.0 && den > 0.0 {
            let v = num / den;
            return (v.is_finite() && (1.0..=240.0).contains(&v)).then_some(v);
        }
        None
    } else {
        let v: f64 = s.parse().ok()?;
        (v.is_finite() && (1.0..=240.0).contains(&v)).then_some(v)
    }
}

fn parse_video_rotation(video: Option<&serde_json::Value>) -> i32 {
    let Some(stream) = video else {
        return 0;
    };
    if let Some(rot_str) = stream
        .get("tags")
        .and_then(|t| t.get("rotate"))
        .and_then(serde_json::Value::as_str)
        && let Ok(rot) = rot_str.trim().parse::<i32>()
    {
        return rot;
    }
    if let Some(side_list) = stream
        .get("side_data_list")
        .and_then(serde_json::Value::as_array)
    {
        for item in side_list {
            if let Some(rot) = item.get("rotation").and_then(serde_json::Value::as_i64) {
                return rot as i32;
            }
            if let Some(rot) = item.get("rotation").and_then(serde_json::Value::as_f64) {
                return rot.round() as i32;
            }
        }
    }
    0
}

pub fn probe_with_ffprobe(path: &Path) -> Result<VideoProbeInfo, ProbeError> {
    let Some(ffprobe) = resolve_tool("ffprobe") else {
        return Err(ProbeError::ToolUnavailable);
    };
    let mut command = Command::new(ffprobe);
    hide_console_window(&mut command);
    let output = command
        .args(["-v", "error", "-show_streams", "-show_format", "-of", "json"])
        .arg(path)
        .output()
        .map_err(|_| ProbeError::ToolUnavailable)?;
    if !output.status.success() {
        return Err(ProbeError::CommandFailed(format!(
            "exit={:?}; {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| ProbeError::InvalidOutput(error.to_string()))?;
    let streams = parsed
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ProbeError::InvalidOutput("缺少 streams".into()))?;
    let video = streams.iter().find(|stream| {
        stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
    });
    let audio_streams = streams
        .iter()
        .filter(|stream| {
            stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("audio")
        })
        .count() as u32;
    let format_name = parsed
        .get("format")
        .and_then(|format| format.get("format_name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let container = classify_path(path).map(|item| item.container).unwrap_or_else(|| {
        if format_name.contains("matroska") {
            VideoContainer::Matroska
        } else {
            VideoContainer::Unknown
        }
    });
    let codec_name = video
        .and_then(|stream| stream.get("codec_name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let parse_u32 = |key: &str| {
        video
            .and_then(|stream| stream.get(key))
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32)
    };
    let fps = video
        .and_then(|s| s.get("avg_frame_rate").and_then(serde_json::Value::as_str))
        .and_then(parse_rational_fps)
        .or_else(|| {
            video
                .and_then(|s| s.get("r_frame_rate").and_then(serde_json::Value::as_str))
                .and_then(parse_rational_fps)
        })
        .unwrap_or(30.0);
    let rotation = parse_video_rotation(video);
    let duration_ms = parsed
        .get("format")
        .and_then(|format| format.get("duration"))
        .and_then(serde_json::Value::as_str)
        .and_then(|value| value.parse::<f64>().ok())
        .or_else(|| {
            video
                .and_then(|s| s.get("duration"))
                .and_then(serde_json::Value::as_str)
                .and_then(|v| v.parse::<f64>().ok())
        })
        .map(|value| (value.max(0.0) * 1000.0).round() as u64);

    Ok(VideoProbeInfo {
        container,
        codec: codec_from_name(&codec_name),
        codec_name,
        width: parse_u32("width"),
        height: parse_u32("height"),
        rotation,
        fps,
        duration_ms,
        video_streams: u32::from(video.is_some()),
        audio_streams,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_covers_requested_containers_and_codecs() {
        for ext in ["mp4", "mkv", "webm", "mov", "braw", "r3d"] {
            assert!(classify_extension(ext).is_some(), "missing {ext}");
        }
        assert_eq!(codec_from_name("hevc"), VideoCodec::Hevc);
        assert_eq!(codec_from_name("av01"), VideoCodec::Av1);
        assert_eq!(codec_from_name("prores_ks"), VideoCodec::ProRes);
    }

    #[test]
    fn probe_info_scales_and_rotates_to_even_dimensions() {
        let info = VideoProbeInfo {
            container: VideoContainer::Mov,
            codec: VideoCodec::Hevc,
            codec_name: "hevc".into(),
            width: Some(3840),
            height: Some(2160),
            rotation: -90,
            fps: 29.97,
            duration_ms: Some(15_000),
            video_streams: 1,
            audio_streams: 1,
        };
        assert_eq!(info.effective_dimensions(), Some((2160, 3840)));
        assert_eq!(info.scaled_even_dimensions(1920), Some((1080, 1920)));
    }
}
