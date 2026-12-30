use std::fs;
use std::path::PathBuf;

use lumaview_platform_win::display::atomic_rename_batch;
use lumaview_platform_win::drag::build_hdrop_payload;
use lumaview_platform_win::single_instance::{
    SingleInstanceServer, try_forward_to_named_pipe,
};

#[test]
fn test_hdrop_payload_encodes_utf16_chinese_and_multi_file_paths_with_double_null() {
    let paths = vec![
        PathBuf::from(r"C:\测试相册\尼康 Z8\DSC_0001.NEF"),
        PathBuf::from(r"C:\测试相册\尼康 Z8\DSC_0001.JPG"),
    ];
    let payload = build_hdrop_payload(&paths);
    // DROPFILES header is 20 bytes on Windows: pFiles(u32)=20, pt(8), fNC(u32)=0, fWide(u32)=1
    assert!(payload.len() > 24);
    let p_files = u32::from_le_bytes(payload[0..4].try_into().unwrap());
    let f_wide = u32::from_le_bytes(payload[16..20].try_into().unwrap());
    assert_eq!(p_files, 20);
    assert_eq!(f_wide, 1);

    let wide_slice: Vec<u16> = payload[20..]
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    // Must end with double null terminator (0, 0)
    assert_eq!(&wide_slice[wide_slice.len() - 2..], &[0, 0]);
    let decoded = String::from_utf16(&wide_slice[..wide_slice.len() - 2]).unwrap();
    let parts: Vec<&str> = decoded.split('\0').collect();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0], r"C:\测试相册\尼康 Z8\DSC_0001.NEF");
    assert_eq!(parts[1], r"C:\测试相册\尼康 Z8\DSC_0001.JPG");
}

#[test]
fn test_atomic_rename_batch_rolls_back_on_conflict_and_supports_case_only_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let f1 = tmp.path().join("photo_a.jpg");
    fs::write(&f1, b"hello").unwrap();

    // Case-only rename on Windows
    let f1_upper = tmp.path().join("PHOTO_A.JPG");
    atomic_rename_batch(&[(f1.clone(), f1_upper.clone())]).unwrap();
    let actual_name = fs::read_dir(tmp.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name();
    assert_eq!(actual_name, "PHOTO_A.JPG");

    // Batch rollback on collision of second file
    let p_raw = tmp.path().join("pair.arw");
    let p_jpg = tmp.path().join("pair.jpg");
    let conflict = tmp.path().join("taken.jpg");
    fs::write(&p_raw, b"raw").unwrap();
    fs::write(&p_jpg, b"jpg").unwrap();
    fs::write(&conflict, b"existing").unwrap();

    let res = atomic_rename_batch(&[
        (p_raw.clone(), tmp.path().join("taken.arw")),
        (p_jpg.clone(), conflict.clone()),
    ]);
    assert!(res.is_err());
    // Rollback must preserve original pair intact!
    assert!(p_raw.exists());
    assert!(p_jpg.exists());
    assert!(!tmp.path().join("taken.arw").exists());
}

#[test]
fn test_single_instance_named_pipe_roundtrip() {
    let pipe_name = format!(r"\\.\pipe\LumaViewTestPipe_{}", std::process::id());
    let server = SingleInstanceServer::bind(&pipe_name).unwrap();
    let sent_path = PathBuf::from(r"C:\测试\佳能_787A0051.CR3");

    let forwarded = try_forward_to_named_pipe(&pipe_name, Some(&sent_path));
    assert!(forwarded);

    let received = server.recv_timeout(std::time::Duration::from_secs(2));
    assert_eq!(received, Some(sent_path));
}

#[cfg(windows)]
#[test]
fn test_hkcu_registry_association_registration_and_clean_unregister() {
    use lumaview_platform_win::associations::{
        AssociationScope, query_association_status_with_app_id,
        register_file_associations_with_app_id, unregister_file_associations_with_app_id,
    };

    let test_app_id = format!("LumaViewTestAssoc_{}", std::process::id());
    let fake_exe = PathBuf::from(r"C:\Program Files\LumaView\lumaview.exe");
    let test_exts = ["lumaviewtestext"];

    let count = register_file_associations_with_app_id(
        &test_app_id,
        &fake_exe,
        &test_exts,
        AssociationScope::CurrentUser,
    )
    .unwrap();
    assert_eq!(count, 1);

    // Direct HKCU registration must immediately mark unlocked extensions as registered & default!
    let active = query_association_status_with_app_id(&test_app_id, &test_exts);
    assert_eq!(active.len(), 1);
    assert!(active[0].registered, "extension must be registered");
    assert!(
        active[0].is_default,
        "unlocked extension must become default directly without opening Windows Settings"
    );

    unregister_file_associations_with_app_id(&test_app_id, &test_exts, AssociationScope::CurrentUser)
        .unwrap();

    let after = query_association_status_with_app_id(&test_app_id, &test_exts);
    assert!(!after[0].registered, "unregister must remove capability entry");
    assert!(!after[0].is_default, "unregister must clean up default ProgId");
}

#[test]
fn test_reveal_in_explorer_quotes_paths_with_spaces_and_commas() {
    use lumaview_platform_win::display::format_explorer_select_arg;

    let path = PathBuf::from(r"C:\My Photos, 2026\尼康 Z8\DSC 0001.NEF");
    let arg = format_explorer_select_arg(&path);
    assert_eq!(arg, r#"/select,"C:\My Photos, 2026\尼康 Z8\DSC 0001.NEF""#);
}

#[test]
fn test_cleanup_stale_drag_exports_removes_stale_subdirectories_and_files() {
    use lumaview_platform_win::drag::cleanup_stale_drag_exports;

    let tmp = tempfile::tempdir().unwrap();
    let subdir = tmp.path().join("exp_12345");
    fs::create_dir_all(&subdir).unwrap();
    let nested_jpg = subdir.join("DSC001.jpg");
    fs::write(&nested_jpg, b"jpeg").unwrap();
    let loose_file = tmp.path().join("legacy.jpg");
    fs::write(&loose_file, b"jpeg").unwrap();

    // Sleep briefly and clean up with Duration::ZERO so stale dirs & files are purged
    std::thread::sleep(std::time::Duration::from_millis(20));
    cleanup_stale_drag_exports(tmp.path(), std::time::Duration::from_millis(5));
    assert!(!subdir.exists(), "stale export subdirectory must be removed");
    assert!(!loose_file.exists(), "stale loose file must be removed");
}
