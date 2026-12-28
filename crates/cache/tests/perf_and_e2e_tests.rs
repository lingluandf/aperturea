//! End-to-end performance & multi-brand camera RAW workflow verification suite.

use std::fs;
use std::io::Cursor;
use std::time::{Duration, Instant};

use image::{ImageBuffer, ImageFormat, Rgb};
use lumaview_cache::{CacheEngine, CacheEvent, CacheKey, ResolutionTier};
use lumaview_codec::DecodeMode;
use lumaview_codec::raster::decode_display_frame;
use lumaview_codec::raw_preview::export_embedded_jpg_to_temp;
use lumaview_core::config::{AppConfig, PairedDragPolicy, StandaloneRawDragPolicy};
use lumaview_core::scanner::{ActiveLayer, SortKey, SortOrder, scan_directory};
use lumaview_core::state::{ResolvedDragTarget, resolve_drag_targets};

fn make_jpg(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let mut img = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([
            seed.wrapping_add((x % 64) as u8),
            ((y % 64) as u8).saturating_add(40),
            120,
        ]);
    }
    let mut c = Cursor::new(Vec::new());
    img.write_to(&mut c, ImageFormat::Jpeg).unwrap();
    c.into_inner()
}

fn make_tiff_raw(preview_jpg: &[u8], orientation: u16) -> Vec<u8> {
    let ifd0_off: u32 = 8;
    let jpg_off: u32 = 8 + 2 + 3 * 12 + 4;
    let mut out = Vec::with_capacity(jpg_off as usize + preview_jpg.len());
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd0_off.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    let mut push_e = |tag: u16, ty: u16, cnt: u32, val: u32| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&cnt.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    };
    push_e(0x0112, 3, 1, orientation as u32);
    push_e(0x0201, 4, 1, jpg_off);
    push_e(0x0202, 4, 1, preview_jpg.len() as u32);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(preview_jpg);
    out
}

fn make_raf(preview_jpg: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 0x94];
    out[0..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
    out[0x54..0x58].copy_from_slice(&(0x94u32).to_be_bytes());
    out[0x58..0x5C].copy_from_slice(&(preview_jpg.len() as u32).to_be_bytes());
    out.extend_from_slice(preview_jpg);
    out
}

#[test]
fn test_e2e_multi_brand_camera_album_decode_cache_and_drag_policies() {
    let tmp = tempfile::tempdir().unwrap();
    let album = tmp.path().join("相机测试相册");
    fs::create_dir_all(&album).unwrap();

    let hd_jpg = make_jpg(1920, 1080, 30);
    // 1. Paired Sony ARW + JPG
    fs::write(album.join("DSC00101.ARW"), make_tiff_raw(&hd_jpg, 1)).unwrap();
    fs::write(album.join("DSC00101.JPG"), &hd_jpg).unwrap();
    // 2. Standalone Nikon NEF (portrait orientation 6)
    fs::write(album.join("DSC_0102.NEF"), make_tiff_raw(&hd_jpg, 6)).unwrap();
    // 3. Standalone Fujifilm RAF
    fs::write(album.join("DSCF0103.RAF"), make_raf(&hd_jpg)).unwrap();
    // 4. Standalone DNG + regular JPGs
    fs::write(album.join("L1000104.DNG"), make_tiff_raw(&hd_jpg, 1)).unwrap();
    for i in 5..15 {
        fs::write(
            album.join(format!("IMG_{i:04}.JPG")),
            make_jpg(1600, 1066, (i * 15) as u8),
        )
        .unwrap();
    }

    let entries = scan_directory(&album, true, (SortKey::Name, SortOrder::Asc)).unwrap();
    // 1 paired + 3 standalone RAWs + 10 JPGs = 14 entries
    assert_eq!(entries.len(), 14);

    // Measure Fast Path RAW decode latency
    let nef_entry = entries.iter().find(|e| e.stem == "DSC_0102").unwrap();
    let t0 = Instant::now();
    let nef_frame = decode_display_frame(
        nef_entry.primary_path(),
        2560,
        None,
        DecodeMode::FastPreview,
    )
    .unwrap();
    let nef_ms = t0.elapsed().as_millis();
    // Portrait orientation 6 applied cleanly: 1080 x 1920
    assert_eq!((nef_frame.width, nef_frame.height), (1080, 1920));
    eprintln!("NEF 1080p FastPath decode latency: {nef_ms}ms");

    // Verify Standalone RAW -> ExtractEmbeddedJpg drag export produces valid oriented JPG
    let mut cfg = AppConfig {
        standalone_raw_drag_policy: StandaloneRawDragPolicy::ExtractEmbeddedJpg,
        ..Default::default()
    };
    let drag_target = resolve_drag_targets(nef_entry, ActiveLayer::RawEmbeddedPreview, &cfg);
    match drag_target {
        ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(raw_p) => {
            let exported = export_embedded_jpg_to_temp(&raw_p, &tmp.path().join("drag_tmp")).unwrap();
            let opened = image::open(&exported).unwrap();
            assert_eq!((opened.width(), opened.height()), (1080, 1920));
        }
        other => panic!("expected ExtractEmbeddedJpgFromRaw, got {other:?}"),
    }

    // Verify Paired ARW+JPG drag policies decoupled from JPEG preview
    let paired = entries.iter().find(|e| e.stem == "DSC00101").unwrap();
    cfg.paired_drag_policy = PairedDragPolicy::PreferRaw;
    assert_eq!(
        resolve_drag_targets(paired, ActiveLayer::CompanionJpg, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![album.join("DSC00101.ARW")])
    );

    // Run CacheEngine prefetch + verify L2 cache hit < 5ms on arrow-key advance
    let engine = CacheEngine::new(
        tmp.path().join("e2e_cache.redb"),
        512 * 1024 * 1024,
        64 * 1024 * 1024,
    )
    .unwrap();

    engine.update_navigation(0, 1, &entries, 1, 2048, false);
    // Allow background directional prefetch to warm neighbors (+1..+5)
    let wait_start = Instant::now();
    let version = entries[1].version_for_layer(entries[1].default_layer());
    let key_next = CacheKey::new(
        entries[1].primary_path().to_path_buf(),
        version.mtime_secs,
        version.size_bytes,
        ResolutionTier::DisplayProxy(2048),
        false,
    );
    while wait_start.elapsed() < Duration::from_secs(5) {
        if engine.get_cached_display(&key_next).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    let hit_t0 = Instant::now();
    let hit = engine.get_cached_display(&key_next);
    let hit_us = hit_t0.elapsed().as_micros();
    assert!(hit.is_some(), "directional prefetch must warm next photo into L2 RAM cache");
    assert!(hit_us < 5000, "L2 cache hit took {hit_us}us, expected <5ms");
    eprintln!("Directional prefetch L2 cache hit latency: {hit_us}us");

    // Revisit the same keys so queued, running and cached requests all race with navigation.
    let steps = 50;
    for step in 0..steps {
        engine.update_navigation(step % entries.len(), 1, &entries, (step + 10) as u64, 2048, false);
    }
    let last_gen = (steps - 1 + 10) as u64;
    let last_index = (steps - 1) % entries.len();
    let mut got_final = false;
    let t_wait = Instant::now();
    while t_wait.elapsed() < Duration::from_secs(5) {
        for ev in engine.poll_ready_events() {
            match ev {
                CacheEvent::DisplayReady { index, generation, path, .. } => {
                    assert_eq!((index, generation), (last_index, last_gen));
                    assert_eq!(path, entries[last_index].primary_path());
                    got_final = true;
                }
                CacheEvent::DecodeFailed { error, .. } => panic!("unexpected failure: {error}"),
                _ => {}
            }
        }
        if got_final {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(got_final, "final frame must arrive cleanly after full-album rapid flip");
}
