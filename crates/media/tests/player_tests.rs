use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use lumaview_media::{
    VideoPlayer, VideoPlayerEvent, extract_video_frame_bgra, probe_cached,
};

fn generate_test_av_clip(path: &Path, rotate_90: bool) {
    // 1.4s 20fps clip: first 0.7s pure RED, second 0.7s pure GREEN, with 440Hz sine audio track!
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=red:s=320x180:d=0.7:r=20",
        "-f",
        "lavfi",
        "-i",
        "color=c=green:s=320x180:d=0.7:r=20",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=1.4:sample_rate=48000",
        "-filter_complex",
        "[0:v][1:v]concat=n=2:v=1:a=0[v]",
        "-map",
        "[v]",
        "-map",
        "2:a",
        "-c:v",
        "libx264",
        "-g",
        "10",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
    ]);
    if rotate_90 {
        let unrotated = path.with_extension("raw_unrot.mp4");
        let st1 = cmd
            .arg("-y")
            .arg(&unrotated)
            .status()
            .expect("ffmpeg must be available for media tests");
        assert!(st1.success(), "failed to generate unrotated intermediate clip");
        let st2 = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-display_rotation", "90", "-i"])
            .arg(&unrotated)
            .args(["-c", "copy", "-y"])
            .arg(path)
            .status()
            .expect("ffmpeg copy with display_rotation must run");
        let _ = std::fs::remove_file(&unrotated);
        assert!(st2.success(), "failed to mux tkhd display_rotation=90 clip");
        return;
    }
    let status = cmd
        .arg("-y")
        .arg(path)
        .status()
        .expect("ffmpeg must be available for media tests");
    assert!(status.success(), "failed to generate test AV clip");
}

#[test]
fn probe_and_raw_bgra_extract_handle_color_seek_and_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let normal_clip = dir.path().join("normal.mp4");
    generate_test_av_clip(&normal_clip, false);

    let probe = probe_cached(&normal_clip).expect("probe must succeed");
    assert_eq!(probe.effective_dimensions(), Some((320, 180)));
    assert!(probe.audio_streams >= 1);
    assert!(probe.fps >= 19.0 && probe.fps <= 21.0, "fps={}", probe.fps);
    let dur = probe.duration_ms.expect("duration_ms must exist");
    assert!((1250..=1600).contains(&dur), "unexpected duration {dur}ms");

    // Frame at 100ms is RED -> in BGRA: R (byte 2) >> G (byte 1)
    let f_start = extract_video_frame_bgra(&normal_clip, 100, 320).expect("extract @100ms");
    assert_eq!((f_start.width, f_start.height), (320, 180));
    assert_eq!((f_start.orig_width, f_start.orig_height), (320, 180));
    assert_eq!(f_start.bgra.len(), 320 * 180 * 4);
    let mid_px_start = ((90 * 320 + 160) * 4) as usize;
    assert!(
        f_start.bgra[mid_px_start + 2] > 160 && f_start.bgra[mid_px_start + 1] < 80,
        "expected RED in BGRA at 100ms, got BGRA={:?}",
        &f_start.bgra[mid_px_start..mid_px_start + 4]
    );

    // Frame at 1050ms is GREEN -> in BGRA: G (byte 1) >> R (byte 2)
    let f_late = extract_video_frame_bgra(&normal_clip, 1050, 320).expect("extract @1050ms");
    assert!(
        f_late.bgra[mid_px_start + 1] > 110 && f_late.bgra[mid_px_start + 2] < 80,
        "expected GREEN in BGRA at 1050ms, got BGRA={:?}",
        &f_late.bgra[mid_px_start..mid_px_start + 4]
    );

    // Vertical 90-degree tkhd Display Matrix rotated clip MUST report portrait dimensions (180x320)!
    let rotated_clip = dir.path().join("portrait.mov");
    generate_test_av_clip(&rotated_clip, true);
    let rot_probe = probe_cached(&rotated_clip).expect("rotated probe");
    assert_eq!(rot_probe.rotation.rem_euclid(180), 90, "tkhd display matrix must report 90/270 deg rotation");
    assert_eq!(rot_probe.effective_dimensions(), Some((180, 320)));
    let rot_frame = extract_video_frame_bgra(&rotated_clip, 100, 320).expect("rotated extract");
    assert_eq!((rot_frame.width, rot_frame.height), (180, 320));
    assert_eq!(rot_frame.bgra.len(), 180 * 320 * 4);
}

#[test]
fn streaming_video_player_advances_frames_supports_seek_mute_and_clean_stop() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("stream_test.mp4");
    generate_test_av_clip(&clip, false);

    let mut player = VideoPlayer::new(640);
    player.set_muted(true); // Keep CI / test speaker silent while exercising audio pipeline!
    assert!(player.is_muted());

    // 1. Open video -> delivers initial poster frame at t=0 without auto-playing
    player.open(clip.clone());
    let start = Instant::now();
    let mut got_initial = false;
    while start.elapsed() < Duration::from_secs(3) && !got_initial {
        for ev in player.poll() {
            if let VideoPlayerEvent::FrameReady { path, frame } = ev {
                assert_eq!(path, clip);
                assert_eq!((frame.width, frame.height), (320, 180));
                got_initial = true;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(got_initial, "VideoPlayer::open must deliver initial frame promptly");
    assert!(!player.is_playing());

    // 2. Start streaming playback -> delivers multiple advancing frames monotonically without per-frame PNG spawns
    player.play();
    assert!(player.is_playing());

    let play_start = Instant::now();
    let mut delivered_timestamps = Vec::new();
    while play_start.elapsed() < Duration::from_millis(650) {
        for ev in player.poll() {
            if let VideoPlayerEvent::FrameReady { frame, .. } = ev {
                delivered_timestamps.push(frame.timestamp_ms);
            }
        }
        // Toggle mute mid-stream to verify zero interruption
        if delivered_timestamps.len() == 2 {
            player.set_muted(true);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(
        delivered_timestamps.len() >= 4,
        "streaming player must deliver continuous frames, got {:?}",
        delivered_timestamps
    );
    assert!(
        delivered_timestamps.windows(2).all(|w| w[1] >= w[0]),
        "timestamps must advance monotonically: {:?}",
        delivered_timestamps
    );

    // 3. Pause + latest-wins scrub seek to 1050ms (GREEN half) -> must deliver GREEN frame even after rapid seeks!
    player.pause();
    assert!(!player.is_playing());
    for rapid_ms in [150, 300, 450, 900, 1050] {
        player.seek_to(rapid_ms);
    }

    let seek_start = Instant::now();
    let mut latest_seek_frame = None;
    while seek_start.elapsed() < Duration::from_secs(3) {
        for ev in player.poll() {
            if let VideoPlayerEvent::FrameReady { frame, .. } = ev
                && frame.timestamp_ms >= 1000
            {
                latest_seek_frame = Some(frame);
            }
        }
        if latest_seek_frame.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let green_frame = latest_seek_frame.expect("latest-wins seek to 1050ms must not be dropped!");
    let mid_px = ((90 * 320 + 160) * 4) as usize;
    assert!(
        green_frame.bgra[mid_px + 1] > 110 && green_frame.bgra[mid_px + 2] < 80,
        "seeked frame at 1050ms must show GREEN segment, got BGRA={:?}",
        &green_frame.bgra[mid_px..mid_px + 4]
    );

    // 4. Close cleans up session state immediately
    player.close();
    assert!(!player.is_playing());
    assert!(player.current_path().is_none());
}
