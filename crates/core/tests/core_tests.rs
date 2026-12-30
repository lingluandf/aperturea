use std::fs;
use std::path::{Path, PathBuf};

use lumaview_core::config::{
    AppConfig, PairedDeletePolicy, PairedDragPolicy, StandaloneRawDragPolicy, ThemeMode,
};
use lumaview_core::formats::{
    CameraBrandHint, FormatKind, all_supported_extensions, classify_extension,
    common_image_extensions, raw_extensions,
};
use lumaview_core::scanner::{ActiveLayer, SortKey, SortOrder, find_entry_index, scan_directory};
use lumaview_core::state::{
    CompareModeState, RenameValidationError, ResolvedDragTarget, TransformState, ViewerState,
    resolve_delete_targets, resolve_drag_targets, resolve_open_with_target, resolve_rename_targets,
};

#[test]
fn test_format_registry_covers_all_23_raw_and_13_standard_extensions() {
    let expected_raw = [
        "nef", "nrw", "arw", "sr2", "srf", "cr3", "cr2", "crw", "raf", "dng", "raw", "rwl",
        "orf", "ori", "rw2", "pef", "3fr", "fff", "iiq", "srw", "kdc", "erf", "mrw", "x3f",
    ];
    for ext in expected_raw {
        let info = classify_extension(ext).unwrap_or_else(|| panic!("missing RAW ext: {ext}"));
        assert_eq!(info.kind, FormatKind::CameraRaw, "ext {ext} must be CameraRaw");
    }
    assert!(raw_extensions().len() >= 23);

    let expected_std = [
        "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "ico", "qoi", "tga", "jxl",
        "svg", "heic", "hif",
    ];
    for ext in expected_std {
        let info = classify_extension(ext).unwrap_or_else(|| panic!("missing std ext: {ext}"));
        assert_ne!(info.kind, FormatKind::CameraRaw, "ext {ext} must not be CameraRaw");
    }
    assert!(all_supported_extensions().len() >= 36);
    assert!(common_image_extensions().contains(&"jpg"));
    assert!(classify_extension("CR3").is_some());
    assert_eq!(classify_extension("nef").unwrap().brand, CameraBrandHint::Nikon);
    assert_eq!(classify_extension("arw").unwrap().brand, CameraBrandHint::Sony);
    assert_eq!(classify_extension("cr3").unwrap().brand, CameraBrandHint::Canon);
    assert_eq!(classify_extension("raf").unwrap().brand, CameraBrandHint::Fujifilm);
    for video_ext in ["mp4", "mov", "mkv", "webm", "avi", "m4v"] {
        assert_eq!(
            classify_extension(video_ext).map(|f| f.kind),
            Some(FormatKind::Video),
            "video ext {video_ext} must classify as FormatKind::Video"
        );
    }
    assert!(classify_extension("txt").is_none());
    assert!(classify_extension("pdf").is_none());
}

#[test]
fn test_scanner_natural_sort_and_raw_jpg_pairing() {
    let tmp = tempfile::tempdir().unwrap();
    let files = [
        "IMG_10.JPG",
        "IMG_2.JPG",
        "DSC001.ARW",
        "DSC001.JPG",
        "DSC001.MP4",
        "DSC002.NEF",
        "clip.mp4",
        "notes.txt",
        "中文照片_1.CR3",
        "中文照片_1.jpg",
    ];
    for f in files {
        fs::write(tmp.path().join(f), b"stub").unwrap();
    }

    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    // 7 unified media entries: DSC001 (paired RAW+JPG), DSC001.MP4 (standalone video, never hijacks RAW+JPG pair!),
    // DSC002 (standalone NEF), IMG_2, IMG_10, clip.mp4, 中文照片_1 (paired); notes.txt is ignored.
    assert_eq!(entries.len(), 7);

    let names: Vec<String> = entries.iter().map(|e| e.display_name().to_owned()).collect();
    let idx_2 = names.iter().position(|n| n == "IMG_2.JPG").unwrap();
    let idx_10 = names.iter().position(|n| n == "IMG_10.JPG").unwrap();
    assert!(idx_2 < idx_10, "natural sort must put IMG_2 before IMG_10");

    let dsc1 = entries
        .iter()
        .find(|e| e.stem == "DSC001" && !e.is_video())
        .unwrap();
    assert!(dsc1.is_paired());
    assert_eq!(dsc1.default_layer(), ActiveLayer::CompanionJpg);
    assert!(dsc1.raw_path.as_ref().unwrap().ends_with("DSC001.ARW"));
    assert!(dsc1.jpg_path.as_ref().unwrap().ends_with("DSC001.JPG"));

    let dsc1_video = entries
        .iter()
        .find(|e| e.display_name() == "DSC001.MP4")
        .unwrap();
    assert!(dsc1_video.is_video());
    assert!(!dsc1_video.is_paired());

    let dsc2 = entries.iter().find(|e| e.stem == "DSC002").unwrap();
    assert!(!dsc2.is_paired());
    assert_eq!(dsc2.default_layer(), ActiveLayer::RawEmbeddedPreview);

    let cn_idx = find_entry_index(&entries, &tmp.path().join("中文照片_1.CR3")).unwrap();
    assert_eq!(entries[cn_idx].stem, "中文照片_1");

    // Pairing disabled separates RAW and JPG while keeping standalone videos intact
    let unpaired = scan_directory(tmp.path(), false, (SortKey::Name, SortOrder::Asc)).unwrap();
    assert_eq!(unpaired.len(), 9);
}

#[test]
fn test_drag_target_resolution_decoupled_from_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let raw = tmp.path().join("787A0051.CR3");
    let jpg = tmp.path().join("787A0051.JPG");
    fs::write(&raw, b"raw").unwrap();
    fs::write(&jpg, b"jpg").unwrap();

    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let paired = &entries[0];

    // Even when previewing CompanionJpg, user policy controls what gets copied!
    let mut cfg = AppConfig {
        paired_drag_policy: PairedDragPolicy::PreferRaw,
        ..Default::default()
    };
    assert_eq!(
        resolve_drag_targets(paired, ActiveLayer::CompanionJpg, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![raw.clone()])
    );

    cfg.paired_drag_policy = PairedDragPolicy::PreferJpg;
    assert_eq!(
        resolve_drag_targets(paired, ActiveLayer::RawEmbeddedPreview, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![jpg.clone()])
    );

    cfg.paired_drag_policy = PairedDragPolicy::FollowActiveLayer;
    assert_eq!(
        resolve_drag_targets(paired, ActiveLayer::CompanionJpg, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![jpg.clone()])
    );
    assert_eq!(
        resolve_drag_targets(paired, ActiveLayer::RawTrueSensor, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![raw.clone()])
    );

    cfg.paired_drag_policy = PairedDragPolicy::BothFiles;
    assert_eq!(
        resolve_drag_targets(paired, ActiveLayer::CompanionJpg, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![raw.clone(), jpg.clone()])
    );

    // Standalone RAW (no companion JPG)
    let tmp2 = tempfile::tempdir().unwrap();
    let solo_raw = tmp2.path().join("DSC_9999.NEF");
    fs::write(&solo_raw, b"nef").unwrap();
    let solo_entries = scan_directory(tmp2.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let solo = &solo_entries[0];

    cfg.standalone_raw_drag_policy = StandaloneRawDragPolicy::OriginalRaw;
    assert_eq!(
        resolve_drag_targets(solo, ActiveLayer::RawEmbeddedPreview, &cfg),
        ResolvedDragTarget::PhysicalFiles(vec![solo_raw.clone()])
    );

    cfg.standalone_raw_drag_policy = StandaloneRawDragPolicy::ExtractEmbeddedJpg;
    assert_eq!(
        resolve_drag_targets(solo, ActiveLayer::RawEmbeddedPreview, &cfg),
        ResolvedDragTarget::ExtractEmbeddedJpgFromRaw(solo_raw.clone())
    );
}

#[test]
fn test_paired_delete_rename_and_open_with_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let raw = tmp.path().join("A7M4_001.ARW");
    let jpg = tmp.path().join("A7M4_001.JPG");
    fs::write(&raw, b"r").unwrap();
    fs::write(&jpg, b"j").unwrap();
    let entries = scan_directory(tmp.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    let entry = &entries[0];

    let mut cfg = AppConfig::default();
    assert_eq!(cfg.paired_delete_policy, PairedDeletePolicy::BothFiles);
    assert_eq!(
        resolve_delete_targets(entry, ActiveLayer::CompanionJpg, &cfg),
        vec![raw.clone(), jpg.clone()]
    );

    cfg.paired_delete_policy = PairedDeletePolicy::ActiveOnly;
    assert_eq!(
        resolve_delete_targets(entry, ActiveLayer::CompanionJpg, &cfg),
        vec![jpg.clone()]
    );

    // Open With prioritizes RAW for pro editors even when previewing JPG
    assert_eq!(resolve_open_with_target(entry, ActiveLayer::CompanionJpg, true), raw);
    assert_eq!(resolve_open_with_target(entry, ActiveLayer::CompanionJpg, false), jpg);

    // Paired rename keeps both extensions intact and rejects Windows reserved names
    let renamed = resolve_rename_targets(entry, "北京夜景_01").unwrap();
    assert_eq!(renamed.len(), 2);
    assert_eq!(renamed[0].1, tmp.path().join("北京夜景_01.ARW"));
    assert_eq!(renamed[1].1, tmp.path().join("北京夜景_01.JPG"));

    assert_eq!(
        resolve_rename_targets(entry, "CON"),
        Err(RenameValidationError::ReservedWindowsName)
    );
    assert_eq!(
        resolve_rename_targets(entry, "bad:name"),
        Err(RenameValidationError::IllegalCharacter)
    );
    assert_eq!(
        resolve_rename_targets(entry, "trailing."),
        Err(RenameValidationError::TrailingDotOrSpace)
    );
}

#[test]
fn test_2up_pin_left_browse_right_and_transform_state() {
    let mut cmp = CompareModeState::enter(2, 5);
    assert_eq!(cmp.left_index, 2);
    assert_eq!(cmp.right_index, 3);
    cmp.advance_right(1, 5);
    assert_eq!(cmp.right_index, 4);
    cmp.advance_right(1, 5);
    assert_eq!(cmp.right_index, 0);
    cmp.advance_right(1, 5);
    assert_eq!(cmp.right_index, 1);
    // Skipping pinned left_index = 2
    cmp.advance_right(1, 5);
    assert_eq!(cmp.right_index, 3);
    cmp.swap_panes();
    assert_eq!(cmp.left_index, 3);
    assert_eq!(cmp.right_index, 2);

    let mut tr = TransformState::default();
    assert!(tr.is_identity());
    tr.rotate_cw();
    tr.toggle_flip_h();
    assert!(!tr.is_identity());
    assert_eq!(tr.quarter_turns, 1);
    assert!(tr.flip_h);
    tr.reset();
    assert!(tr.is_identity());
}

#[test]
fn viewer_steps_keep_wrap_direction_and_compare_layers_in_sync() {
    let mut state = ViewerState::default();
    assert_eq!(state.step(1, false), None);
    assert_eq!(state.current_path(), None);
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.png", "b.jpg", "b.nef", "c.png"] {
        fs::write(dir.path().join(name), b"stub").unwrap();
    }
    state.entries = scan_directory(dir.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap();
    assert_eq!(state.step(-1, false), Some(1));
    assert_eq!((state.current_index, state.last_direction), (2, -1));
    assert_eq!(state.step(1, false), Some(2));
    assert_eq!((state.current_index, state.last_direction), (0, 1));

    state.compare = Some(CompareModeState::enter(0, 3));
    assert_eq!(state.navigate_to(2, false), 3);
    assert_eq!(state.compare.unwrap().right_index, 2);
    // A filmstrip click on the pinned photo must not overwrite the right selection.
    assert_eq!(state.navigate_to(0, true), 3);
    assert_eq!(state.current_index, 2);
    assert_eq!(state.step(1, true), Some(4));
    assert_eq!(state.current_index, state.compare.unwrap().right_index);
    assert_eq!((state.current_index, state.last_direction), (1, 1));
    assert_eq!(state.active_layer, ActiveLayer::RawTrueSensor);
    assert_eq!(state.current_path().unwrap(), dir.path().join("b.nef"));
    assert_eq!(state.step(-1, true), Some(5));
    assert_eq!((state.current_index, state.last_direction), (2, -1));
    assert_eq!(state.active_layer, ActiveLayer::StandaloneRaster);
    assert_eq!(state.step(1, false), Some(6));
    assert_eq!(state.active_layer, ActiveLayer::CompanionJpg);
    assert_eq!(state.current_path().unwrap(), dir.path().join("b.jpg"));
}

#[test]
fn test_config_roundtrip_toml() {
    let mut cfg = AppConfig::default();
    assert_eq!(cfg.theme, ThemeMode::Dark);
    assert!(!cfg.first_run_prompt_completed);
    cfg.first_run_prompt_completed = true;
    cfg.paired_drag_policy = PairedDragPolicy::PreferRaw;
    cfg.standalone_raw_drag_policy = StandaloneRawDragPolicy::ExtractEmbeddedJpg;
    cfg.cache.ram_budget_mb = 4096;

    let raw_toml = toml::to_string_pretty(&cfg).unwrap();
    let parsed: AppConfig = toml::from_str(&raw_toml).unwrap();
    assert_eq!(parsed, cfg);
    let _ = Path::new("ok");
    let _ = PathBuf::from("ok");
}

#[test]
fn test_compare_mode_entry_removal_updates_indices_and_exits_when_under_two() {
    use lumaview_core::state::{ComparePane, CompareRemovalOutcome};

    // 4 entries: left=1, right=2, focused=Right; remove right (2) -> new_len=3
    let mut cmp = CompareModeState {
        left_index: 1,
        right_index: 2,
        focused: ComparePane::Right,
    };
    let out = cmp.on_entry_removed(2, 3);
    assert_eq!(out, CompareRemovalOutcome::KeepBoth { reload_left: false, reload_right: true });
    assert_eq!(cmp.left_index, 1);
    assert_eq!(cmp.right_index, 2); // shifted into next slot (old 3 -> new 2), still != left

    // Remove left (1) when left=1, right=2 -> left shifts to 0, right shifts to 1 (old 2 -> 1)
    let mut cmp2 = CompareModeState {
        left_index: 1,
        right_index: 2,
        focused: ComparePane::Left,
    };
    let out2 = cmp2.on_entry_removed(1, 2);
    assert_eq!(out2, CompareRemovalOutcome::KeepBoth { reload_left: true, reload_right: false });
    assert_ne!(cmp2.left_index, cmp2.right_index);
    assert!(cmp2.left_index < 2 && cmp2.right_index < 2);

    // Removing when only 1 entry remains -> must exit compare mode cleanly!
    let mut cmp3 = CompareModeState {
        left_index: 0,
        right_index: 1,
        focused: ComparePane::Right,
    };
    let out3 = cmp3.on_entry_removed(1, 1);
    assert_eq!(out3, CompareRemovalOutcome::ExitCompare { remaining_index: 0 });
}

#[test]
fn paired_layers_use_independent_versions_without_changing_sort_size() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("one.NEF");
    fs::write(&raw, b"raw123").unwrap();
    fs::write(dir.path().join("one.JPG"), b"jpg").unwrap();
    let scan = || scan_directory(dir.path(), true, (SortKey::Name, SortOrder::Asc)).unwrap().remove(0);
    let entry = scan();
    let jpg = entry.version_for_layer(ActiveLayer::CompanionJpg);
    assert_eq!(entry.size_bytes, 9);
    assert_eq!(jpg.size_bytes, 3);
    assert_eq!(entry.version_for_layer(ActiveLayer::RawTrueSensor).size_bytes, 6);
    fs::write(raw, b"replacement").unwrap();
    let next = scan();
    assert_eq!(next.version_for_layer(next.default_layer()), jpg);
    assert_ne!(entry.version_for_layer(ActiveLayer::RawEmbeddedPreview), next.version_for_layer(ActiveLayer::RawEmbeddedPreview));
}
