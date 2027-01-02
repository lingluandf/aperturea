use std::sync::Arc;
use std::time::{Duration, Instant};

use image::{ImageBuffer, ImageFormat, Rgb};
use lumaview_cache::disk::DiskCache;
use lumaview_cache::memory::MemoryCache;
use lumaview_cache::scheduler::compute_directional_prefetch_indices;
use lumaview_cache::vram::VramWindow;
use lumaview_cache::{CacheEngine, CacheKey, ResolutionTier};
use lumaview_adjust::AdjustmentParams;
use lumaview_codec::analyze::HistogramData;
use lumaview_codec::metadata::PhotoMetadata;
use lumaview_codec::{ColorSpaceInfo, DecodeSource, DecodedFrame};
use lumaview_core::scanner::{SortKey, SortOrder, scan_directory};

fn dummy_frame(w: u32, h: u32) -> Arc<DecodedFrame> {
    Arc::new(DecodedFrame {
        width: w,
        height: h,
        orig_width: w,
        orig_height: h,
        bgra_pixels: Arc::new(vec![128u8; (w * h * 4) as usize]),
        source: DecodeSource::Raster,
        color_space: ColorSpaceInfo::Srgb,
    })
}

#[test]
fn test_memory_cache_enforces_byte_budget_and_lru_eviction() {
    // 100x100 BGRA = 40,000 bytes per frame; budget = 100,000 bytes -> holds at most 2 frames
    let mut cache = MemoryCache::new(100_000);
    let k1 = CacheKey::new("a.jpg".into(), 1, 10, ResolutionTier::DisplayProxy(100), false);
    let k2 = CacheKey::new("b.jpg".into(), 1, 10, ResolutionTier::DisplayProxy(100), false);
    let k3 = CacheKey::new("c.jpg".into(), 1, 10, ResolutionTier::DisplayProxy(100), false);

    cache.insert(k1.clone(), dummy_frame(100, 100));
    cache.insert(k2.clone(), dummy_frame(100, 100));
    // Touch k1 so k2 becomes LRU
    assert!(cache.get(&k1).is_some());
    cache.insert(k3.clone(), dummy_frame(100, 100));

    assert!(cache.get(&k1).is_some(), "recently touched k1 must stay");
    assert!(cache.get(&k3).is_some(), "newly inserted k3 must stay");
    assert!(cache.get(&k2).is_none(), "LRU k2 must be evicted under budget");
    assert!(cache.stats().used_bytes <= 100_000);
}

#[test]
fn test_memory_cache_drops_a_single_frame_larger_than_the_budget() {
    let mut cache = MemoryCache::new(16 * 1024);
    let key = CacheKey::new("oversized.jpg".into(), 1, 10, ResolutionTier::DisplayProxy(100), false);

    cache.insert(key.clone(), dummy_frame(100, 100));

    assert!(!cache.contains(&key));
    assert_eq!(cache.stats().used_bytes, 0);
}

#[test]
fn adjusted_fingerprint_isolated_from_source_frame_key() {
    let source = CacheKey::new(
        "same.jpg".into(),
        1,
        10,
        ResolutionTier::DisplayProxy(100),
        false,
    );
    let adjusted = source
        .clone()
        .with_adjustment(AdjustmentParams {
            exposure: 1.0,
            ..AdjustmentParams::default()
        }
        .fingerprint());
    assert_ne!(source, adjusted);
    assert!(!source.is_adjusted());
    assert!(adjusted.is_adjusted());
}

#[test]
fn test_disk_cache_redb_persists_thumbnail_and_metadata_with_blake3_invalidation() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("cache.redb");
    let photo_path = tmp.path().join("富士样张.RAF");

    let meta = PhotoMetadata {
        camera_model: Some("X-T5".into()),
        ..Default::default()
    };
    let hist = HistogramData::default();
    let thumb_bytes = vec![0xFF, 0xD8, 0xFF, 0xD9];

    {
        let disk = DiskCache::open(&db_path, 64 * 1024 * 1024).unwrap();
        disk.put_entry(&photo_path, 1000, 42, &thumb_bytes, &meta, &hist, 88.5)
            .unwrap();
    }

    // Reopen persisted DB -> hit with same (size, mtime), miss if mtime changed
    let disk = DiskCache::open(&db_path, 64 * 1024 * 1024).unwrap();
    let hit = disk.get_entry(&photo_path, 1000, 42).unwrap();
    assert!(hit.is_some());
    assert_eq!(hit.unwrap().metadata.camera_model.as_deref(), Some("X-T5"));

    let stale = disk.get_entry(&photo_path, 1000, 99).unwrap();
    assert!(stale.is_none(), "changed mtime must invalidate cache key");
}

#[test]
fn test_directional_prefetch_prioritizes_forward_then_reverses_on_left_arrow() {
    let fwd = compute_directional_prefetch_indices(10, 1, 30, 8, 2);
    assert_eq!(fwd[0], 11);
    assert_eq!(fwd[1], 12);
    assert!(fwd.contains(&18));
    assert!(fwd.contains(&9));

    let bwd = compute_directional_prefetch_indices(10, -1, 30, 8, 2);
    assert_eq!(bwd[0], 9);
    assert_eq!(bwd[1], 8);
    assert!(bwd.contains(&2));
    assert!(bwd.contains(&11));
}

#[test]
fn test_rapid_60hz_generation_cancellation_and_vram_eviction_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..12 {
        let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(320, 240);
        for px in img.pixels_mut() {
            *px = Rgb([(i * 20) as u8, 80, 160]);
        }
        img.save_with_format(tmp.path().join(format!("img_{i:02}.jpg")), ImageFormat::Jpeg)
            .unwrap();
    }
    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let engine = CacheEngine::new(tmp.path().join("disk.redb"), 64 * 1024 * 1024, 32 * 1024 * 1024).unwrap();

    // Fire rapid navigation advances simulating 60Hz arrow-key hold
    let mut last_gen = 0u64;
    for i in 0..entries.len() {
        last_gen += 1;
        engine.update_navigation(i, 1, &entries, last_gen, 1920, false);
    }

    let start = Instant::now();
    let mut got_latest = false;
    while start.elapsed() < Duration::from_secs(5) {
        for ev in engine.poll_ready_events() {
            if let lumaview_cache::CacheEvent::DisplayReady { index, generation, .. } = ev
                && index == entries.len() - 1 && generation == last_gen {
                    got_latest = true;
                }
        }
        if got_latest {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(got_latest, "latest generation must complete cleanly after rapid scrubbing");

    // VRAM window eviction queue stays strictly bounded
    let mut vram: VramWindow<u32> = VramWindow::new(6);
    for idx in 0..100u32 {
        vram.insert(idx as usize, idx);
    }
    assert!(vram.len() <= 6);
    let evicted = vram.drain_evicted();
    assert!(evicted.len() <= 64);
}

#[test]
fn test_request_layer_updates_generation_and_delivers_uncached_layer() {
    let tmp = tempfile::tempdir().unwrap();
    let jpg_path = tmp.path().join("PAIR_01.JPG");
    let alt_path = tmp.path().join("PAIR_01_ALT.JPG");

    let mut img1 = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(320, 240);
    for px in img1.pixels_mut() {
        *px = Rgb([200, 30, 30]);
    }
    img1.save_with_format(&jpg_path, ImageFormat::Jpeg).unwrap();

    let mut img2 = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(400, 300);
    for px in img2.pixels_mut() {
        *px = Rgb([30, 200, 30]);
    }
    img2.save_with_format(&alt_path, ImageFormat::Jpeg).unwrap();

    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let engine = CacheEngine::new(tmp.path().join("disk.redb"), 64 * 1024 * 1024, 32 * 1024 * 1024).unwrap();

    // Step 1: initial navigation sets current_gen = 1
    engine.update_navigation(0, 1, &entries, 1, 1920, false);

    // Step 2: simulate Space/T layer toggle -> increments generation to 2 and calls request_layer
    // on an uncached file/layer!
    let meta = std::fs::metadata(&alt_path).unwrap();
    engine.request_layer(0, 2, alt_path.clone(), 123, meta.len(), 1920, false);

    let start = Instant::now();
    let mut delivered_gen2 = false;
    while start.elapsed() < Duration::from_secs(3) {
        for ev in engine.poll_ready_events() {
            if let lumaview_cache::CacheEvent::DisplayReady { generation, path, .. } = ev
                && generation == 2 && path == alt_path {
                    delivered_gen2 = true;
                }
        }
        if delivered_gen2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        delivered_gen2,
        "request_layer with new generation 2 must NOT self-cancel on uncached layer!"
    );
}

#[test]
fn test_disk_cache_evicts_oldest_lru_not_newest_under_byte_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("lru_disk.redb");
    // Open with small test budget (200 KB) using open_with_min_budget or direct open
    // Note: DiskCache::open floors max_bytes at 16MB, so insert ~256KB payloads until cap triggers
    // OR test with an explicit custom cap via DiskCache::open_with_budget_for_test / small payloads.
    let disk = DiskCache::open(&db_path, 16 * 1024 * 1024).unwrap();
    let meta = PhotoMetadata::default();
    let hist = HistogramData::default();
    // Insert 70 entries of 300KB each (~21MB > 16MB cap) so eviction runs:
    // Entry 0..5 are oldest; entry 69 is newest; touch entry 0 via get_entry so entry 0 becomes hot!
    let payload = vec![0xABu8; 300 * 1024];
    for i in 0..50u64 {
        let p = tmp.path().join(format!("photo_{i:03}.jpg"));
        disk.put_entry(&p, 1000, i, &payload, &meta, &hist, 10.0).unwrap();
    }
    // Touch photo_000 so it is recently accessed (MRU), while photo_001 remains oldest LRU
    let p0 = tmp.path().join("photo_000.jpg");
    assert!(disk.get_entry(&p0, 1000, 0).unwrap().is_some());

    // Push past 16MB budget
    for i in 50..70u64 {
        let p = tmp.path().join(format!("photo_{i:03}.jpg"));
        disk.put_entry(&p, 1000, i, &payload, &meta, &hist, 10.0).unwrap();
    }

    let p_newest = tmp.path().join("photo_069.jpg");
    let p_oldest_untouched = tmp.path().join("photo_001.jpg");
    assert!(
        disk.get_entry(&p_newest, 1000, 69).unwrap().is_some(),
        "newest inserted entry must survive LRU eviction"
    );
    assert!(
        disk.get_entry(&p0, 1000, 0).unwrap().is_some(),
        "recently accessed entry photo_000 must survive LRU eviction"
    );
    assert!(
        disk.get_entry(&p_oldest_untouched, 1000, 1).unwrap().is_none(),
        "oldest untouched entry photo_001 must be evicted first"
    );
}

#[test]
fn test_high_intensity_scrubbing_delivers_thumbnail_and_display_without_starvation() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..48 {
        let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(640, 480);
        for px in img.pixels_mut() {
            *px = Rgb([(i * 5) as u8, 100, (255 - i * 4) as u8]);
        }
        img.save_with_format(
            tmp.path().join(format!("burst_{i:03}.jpg")),
            ImageFormat::Jpeg,
        )
        .unwrap();
    }
    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let engine = CacheEngine::new(
        tmp.path().join("burst.redb"),
        128 * 1024 * 1024,
        32 * 1024 * 1024,
    )
    .unwrap();

    // Simulate heavy scrubbing across 48 cold photos
    let mut latest_gen = 0u64;
    for i in 0..entries.len() {
        latest_gen += 1;
        engine.update_navigation(i, 1, &entries, latest_gen, 1920, false);
    }

    let last_idx = entries.len() - 1;
    let last_path = entries[last_idx].primary_path().to_path_buf();
    let start = Instant::now();
    let mut got_thumb = engine.get_thumbnail(&last_path).is_some();
    let mut got_display = false;
    while start.elapsed() < Duration::from_secs(5) && !(got_thumb && got_display) {
        for ev in engine.poll_ready_events() {
            match ev {
                lumaview_cache::CacheEvent::ThumbnailReady { path, .. } if path == last_path => {
                    got_thumb = true;
                }
                lumaview_cache::CacheEvent::DisplayReady {
                    index, generation, ..
                } if index == last_idx && generation == latest_gen => {
                    got_display = true;
                }
                _ => {}
            }
        }
        if engine.get_thumbnail(&last_path).is_some() {
            got_thumb = true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(
        got_thumb,
        "final active photo must deliver thumbnail rapidly even after heavy cold scrubbing"
    );
    assert!(
        got_display,
        "final active photo must deliver display frame after heavy cold scrubbing"
    );
}

#[test]
fn test_rapid_scrub_mode_warms_ahead_thumbnails_and_deferred_prefetch_fills_l2() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..24 {
        let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(640, 480);
        for px in img.pixels_mut() {
            *px = Rgb([(i * 10) as u8, 120, 200]);
        }
        img.save_with_format(
            tmp.path().join(format!("scrub_{i:02}.jpg")),
            ImageFormat::Jpeg,
        )
        .unwrap();
    }
    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let engine = CacheEngine::new(
        tmp.path().join("scrub.redb"),
        64 * 1024 * 1024,
        32 * 1024 * 1024,
    )
    .unwrap();

    // Rapid scrub steps 0..10 with defer_heavy_prefetch = true
    let mut g = 0u64;
    for i in 0..=10 {
        g += 1;
        engine.update_navigation_with_mode(i, 1, &entries, g, 1920, false, true);
    }

    // Ahead neighbor #11 thumbnail should warm up rapidly in RAM even during rapid scrub mode
    let ahead_path = entries[11].primary_path().to_path_buf();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) && engine.get_thumbnail(&ahead_path).is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        engine.get_thumbnail(&ahead_path).is_some(),
        "ahead thumbnail must warm in RAM during rapid scrub mode"
    );

    // Once scrubbing settles, deferred prefetch populates L2 HD frames for #11
    engine.schedule_deferred_prefetch(10, 1, &entries, g, 1920);
    let ahead_ver = entries[11].version_for_layer(entries[11].default_layer());
    let ahead_key = CacheKey::new(
        ahead_path,
        ahead_ver.mtime_secs,
        ahead_ver.size_bytes,
        ResolutionTier::DisplayProxy(1920),
        false,
    );
    let start2 = Instant::now();
    while start2.elapsed() < Duration::from_secs(3)
        && engine.get_cached_display(&ahead_key).is_none()
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        engine.get_cached_display(&ahead_key).is_some(),
        "deferred prefetch must populate L2 HD display cache after scrubbing settles"
    );
}

#[test]
fn test_mixed_album_keeps_video_out_of_image_l2_display_cache_while_generating_video_thumbnail() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["00_photo.jpg", "02_photo.jpg"] {
        let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(320, 240);
        for px in img.pixels_mut() {
            *px = Rgb([40, 140, 220]);
        }
        img.save_with_format(tmp.path().join(name), ImageFormat::Jpeg)
            .unwrap();
    }
    let video_path = tmp.path().join("01_clip.mp4");
    let status = match std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=navy:s=320x240:d=0.5:r=10",
            "-pix_fmt",
            "yuv420p",
            "-y",
        ])
        .arg(&video_path)
        .status()
    {
        Ok(status) => status,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping video mixed-album cache test: ffmpeg not found on PATH");
            return;
        }
        Err(err) => panic!("ffmpeg must run in test environment: {err:?}"),
    };
    assert!(status.success(), "ffmpeg test clip creation failed");

    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1].primary_path(), video_path.as_path());

    let engine = CacheEngine::new(
        tmp.path().join("mixed.redb"),
        64 * 1024 * 1024,
        32 * 1024 * 1024,
    )
    .unwrap();

    // Navigate to index 0 (photo): neighbors include index 1 (video) and index 2 (photo)
    engine.update_navigation(0, 1, &entries, 1, 2560, false);

    let photo2_path = entries[2].primary_path().to_path_buf();
    let photo2_ver = entries[2].version_for_layer(entries[2].default_layer());
    let photo2_key = CacheKey::new(
        photo2_path,
        photo2_ver.mtime_secs,
        photo2_ver.size_bytes,
        ResolutionTier::DisplayProxy(2560),
        false,
    );

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5)
        && (engine.get_cached_display(&photo2_key).is_none()
            || engine.get_thumbnail(&video_path).is_none())
    {
        std::thread::sleep(Duration::from_millis(15));
    }

    assert!(
        engine.get_thumbnail(&video_path).is_some(),
        "video first-frame 256px thumbnail must still be prewarmed for filmstrip & 0ms preview"
    );
    assert!(
        engine.get_cached_display(&photo2_key).is_some(),
        "neighbor photo must still be prefetched into L2 DisplayProxy(2560)"
    );

    let video_ver = entries[1].version_for_layer(entries[1].default_layer());
    let video_key = CacheKey::new(
        video_path.clone(),
        video_ver.mtime_secs,
        video_ver.size_bytes,
        ResolutionTier::DisplayProxy(2560),
        false,
    );
    assert!(
        engine.get_cached_display(&video_key).is_none(),
        "video frames must NOT enter image L2 DisplayProxy cache during neighbor prefetch"
    );

    // Navigating directly onto the video entry must NOT schedule a duplicate DisplayReady decode in CacheEngine
    let _ = engine.poll_ready_events();
    engine.update_navigation(1, 1, &entries, 2, 2560, false);
    std::thread::sleep(Duration::from_millis(250));
    let leaked_video_display = engine.poll_ready_events().into_iter().any(|ev| {
        matches!(
            ev,
            lumaview_cache::CacheEvent::DisplayReady { path, .. } if path == video_path
        )
    });
    assert!(
        !leaked_video_display,
        "CacheEngine::update_navigation must not emit competing DisplayReady for video entries"
    );
}
