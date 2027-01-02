//! Compliant Windows 10/11 Open With & Default Apps registration (`HKCU` / `HKLM`).
//! Never tampers with Windows cryptographic `UserChoice` hashes.

use std::path::Path;

use crate::PlatformError;

pub const DEFAULT_APP_ID: &str = "LumaView";
pub const APP_DISPLAY_NAME: &str = "Aperturea 图片查看器";
pub const APP_SHORT_DISPLAY_NAME: &str = "Aperturea";
pub const PROG_ID_DISPLAY_NAME: &str = "Aperturea 媒体文件";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssociationScope {
    CurrentUser,
    AllUsers,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionAssocStatus {
    pub ext: String,
    pub registered: bool,
    pub is_default: bool,
    pub current_handler: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssociationRegistrationResult {
    pub registered_count: usize,
    pub direct_default_count: usize,
    pub statuses: Vec<ExtensionAssocStatus>,
    pub settings_error: Option<String>,
}

/// Registers current-user file associations directly in HKCU (`ProgID`, `OpenWithProgids`,
/// `Capabilities\FileAssociations`, and per-extension default handler for unlocked extensions)
/// and refreshes Explorer immediately — WITHOUT jumping out to Windows Settings!
pub fn register_associations_direct(
    exe_path: &Path,
    exts: &[&str],
) -> Result<AssociationRegistrationResult, PlatformError> {
    let registered_count = register_file_associations(exe_path, exts, AssociationScope::CurrentUser)?;
    let statuses = query_association_status(exts);
    let direct_default_count = statuses.iter().filter(|s| s.is_default).count();
    Ok(AssociationRegistrationResult {
        registered_count,
        direct_default_count,
        statuses,
        settings_error: None,
    })
}

/// Registers the current-user Open With entries, refreshes Explorer, opens the
/// supported Windows default-apps page, and returns one status snapshot.
/// Windows intentionally keeps the final UserChoice decision in the user's hands.
pub fn register_and_open_default_apps(
    exe_path: &Path,
    exts: &[&str],
) -> Result<AssociationRegistrationResult, PlatformError> {
    let registered_count = register_file_associations(exe_path, exts, AssociationScope::CurrentUser)?;
    let settings_error = open_windows_default_apps_page(AssociationScope::CurrentUser)
        .err()
        .map(|error| error.to_string());
    let statuses = query_association_status(exts);
    let direct_default_count = statuses.iter().filter(|s| s.is_default).count();
    Ok(AssociationRegistrationResult {
        registered_count,
        direct_default_count,
        statuses,
        settings_error,
    })
}

pub fn register_file_associations(
    exe_path: &Path,
    exts: &[&str],
    scope: AssociationScope,
) -> Result<usize, PlatformError> {
    register_file_associations_with_app_id(DEFAULT_APP_ID, exe_path, exts, scope)
}

pub fn unregister_file_associations(
    exts: &[&str],
    scope: AssociationScope,
) -> Result<(), PlatformError> {
    unregister_file_associations_with_app_id(DEFAULT_APP_ID, exts, scope)
}

#[cfg(windows)]
pub fn register_file_associations_with_app_id(
    app_id: &str,
    exe_path: &Path,
    exts: &[&str],
    scope: AssociationScope,
) -> Result<usize, PlatformError> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

    let root = match scope {
        AssociationScope::CurrentUser => HKEY_CURRENT_USER,
        AssociationScope::AllUsers => HKEY_LOCAL_MACHINE,
    };

    let exe_str = exe_path.to_string_lossy().to_string();
    let exe_name = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("lumaview.exe");
    let prog_id = format!("{app_id}.Image");
    let icon_val = format!("{exe_str},0");
    let open_cmd = format!("\"{exe_str}\" \"%1\"");
    let is_default_brand = app_id.eq_ignore_ascii_case(DEFAULT_APP_ID);
    let display_name = if is_default_brand {
        APP_DISPLAY_NAME
    } else {
        app_id
    };
    let prog_display = if is_default_brand {
        PROG_ID_DISPLAY_NAME.to_string()
    } else {
        format!("{app_id} 媒体文件")
    };

    // 1. Register shared ProgID under Software\Classes\<AppId>.Image
    set_reg_sz(root, &format!(r"Software\Classes\{prog_id}"), "", &prog_display)?;
    set_reg_sz(
        root,
        &format!(r"Software\Classes\{prog_id}\DefaultIcon"),
        "",
        &icon_val,
    )?;
    set_reg_sz(
        root,
        &format!(r"Software\Classes\{prog_id}\shell\open"),
        "FriendlyAppName",
        display_name,
    )?;
    set_reg_sz(
        root,
        &format!(r"Software\Classes\{prog_id}\shell\open\command"),
        "",
        &open_cmd,
    )?;

    // 1b. Register Software\Classes\Applications\<exe> so Explorer's "Choose another app" shows Chinese Aperturea branding
    let apps_key = format!(r"Software\Classes\Applications\{exe_name}");
    set_reg_sz(root, &apps_key, "FriendlyAppName", display_name)?;
    set_reg_sz(root, &format!(r"{apps_key}\DefaultIcon"), "", &icon_val)?;
    set_reg_sz(
        root,
        &format!(r"{apps_key}\shell\open"),
        "FriendlyAppName",
        display_name,
    )?;
    set_reg_sz(
        root,
        &format!(r"{apps_key}\shell\open\command"),
        "",
        &open_cmd,
    )?;

    // 2. Register Capabilities & RegisteredApplications
    let cap_key = format!(r"Software\{app_id}\Capabilities");
    set_reg_sz(root, &cap_key, "ApplicationName", display_name)?;
    set_reg_sz(
        root,
        &cap_key,
        "ApplicationDescription",
        "极速纯原生相机 RAW、图片与流式视频查看器",
    )?;
    set_reg_sz(root, &cap_key, "ApplicationIcon", &icon_val)?;
    set_reg_sz(root, r"Software\RegisteredApplications", app_id, &cap_key)?;

    // 3. Register each extension in OpenWithProgids + Capabilities\FileAssociations + Applications\SupportedTypes.
    // Only claim `(Default)` under Software\Classes\.ext if absent or already ours (matching installer `createvalueifdoesntexist`).
    let assoc_key = format!(r"{cap_key}\FileAssociations");
    let supported_types_key = format!(r"{apps_key}\SupportedTypes");
    let mut count = 0usize;
    for ext in exts {
        let clean = ext.trim_start_matches('.').to_ascii_lowercase();
        if clean.is_empty() {
            continue;
        }
        let dot_ext = format!(".{clean}");
        let ext_key = format!(r"Software\Classes\{dot_ext}");
        let existing = read_reg_sz(root, &ext_key, "");
        if existing.as_deref().is_none_or(|v| v.is_empty() || v.eq_ignore_ascii_case(&prog_id)) {
            set_reg_sz(root, &ext_key, "", &prog_id)?;
        }
        set_reg_none(
            root,
            &format!(r"Software\Classes\{dot_ext}\OpenWithProgids"),
            &prog_id,
        )?;
        set_reg_sz(root, &assoc_key, &dot_ext, &prog_id)?;
        set_reg_none(root, &supported_types_key, &dot_ext)?;
        count += 1;
    }

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    Ok(count)
}

#[cfg(windows)]
pub fn unregister_file_associations_with_app_id(
    app_id: &str,
    exts: &[&str],
    scope: AssociationScope,
) -> Result<(), PlatformError> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

    let root = match scope {
        AssociationScope::CurrentUser => HKEY_CURRENT_USER,
        AssociationScope::AllUsers => HKEY_LOCAL_MACHINE,
    };
    let prog_id = format!("{app_id}.Image");

    for ext in exts {
        let clean = ext.trim_start_matches('.').to_ascii_lowercase();
        if clean.is_empty() {
            continue;
        }
        let ext_key = format!(r"Software\Classes\.{clean}");
        if read_reg_sz(root, &ext_key, "").as_deref() == Some(prog_id.as_str()) {
            let _ = delete_reg_value(root, &ext_key, "");
        }
        let _ = delete_reg_value(
            root,
            &format!(r"Software\Classes\.{clean}\OpenWithProgids"),
            &prog_id,
        );
    }
    let _ = delete_reg_value(root, r"Software\RegisteredApplications", app_id);
    let _ = delete_reg_tree(root, &format!(r"Software\{app_id}"));
    let _ = delete_reg_tree(root, &format!(r"Software\Classes\{prog_id}"));
    if app_id.eq_ignore_ascii_case(DEFAULT_APP_ID) {
        let _ = delete_reg_tree(root, r"Software\Classes\Applications\lumaview.exe");
    }

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
    Ok(())
}

#[cfg(windows)]
pub fn query_association_status(exts: &[&str]) -> Vec<ExtensionAssocStatus> {
    query_association_status_with_app_id(DEFAULT_APP_ID, exts)
}

#[cfg(windows)]
pub fn query_association_status_with_app_id(
    app_id: &str,
    exts: &[&str],
) -> Vec<ExtensionAssocStatus> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let prog_id = format!("{app_id}.Image");
    let assoc_subkey = format!(r"Software\{app_id}\Capabilities\FileAssociations");
    let mut out = Vec::with_capacity(exts.len());
    for ext in exts {
        let clean = ext.trim_start_matches('.').to_ascii_lowercase();
        let dot = format!(".{clean}");
        let registered = read_reg_sz(HKEY_CURRENT_USER, &assoc_subkey, &dot).is_some()
            || read_reg_sz(HKEY_LOCAL_MACHINE, &assoc_subkey, &dot).is_some();

        let current_prog = read_reg_sz(
            HKEY_CURRENT_USER,
            &format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{dot}\UserChoice"
            ),
            "ProgId",
        )
        .filter(|s| !s.is_empty())
        .or_else(|| {
            read_reg_sz(HKEY_CURRENT_USER, &format!(r"Software\Classes\{dot}"), "")
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            read_reg_sz(HKEY_LOCAL_MACHINE, &format!(r"Software\Classes\{dot}"), "")
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "未设置".into());

        let is_default = current_prog.eq_ignore_ascii_case(&prog_id);
        let current_handler = if is_default {
            if app_id.eq_ignore_ascii_case(DEFAULT_APP_ID) {
                APP_SHORT_DISPLAY_NAME.to_owned()
            } else {
                app_id.to_owned()
            }
        } else {
            current_prog
        };

        out.push(ExtensionAssocStatus {
            ext: clean,
            registered,
            is_default,
            current_handler,
        });
    }
    out
}

#[cfg(windows)]
pub fn open_windows_default_apps_page(scope: AssociationScope) -> Result<(), PlatformError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    let uri = match scope {
        AssociationScope::CurrentUser => {
            format!("ms-settings:defaultapps?registeredAppUser={DEFAULT_APP_ID}")
        }
        AssociationScope::AllUsers => {
            format!("ms-settings:defaultapps?registeredAppMachine={DEFAULT_APP_ID}")
        }
    };
    let wide_op: Vec<u16> = std::ffi::OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let wide_uri: Vec<u16> = std::ffi::OsStr::new(&uri)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        // Safe to call from a background worker thread (avoids pumping Win32/COM messages on GPUI's UI thread).
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _com_guard = ComGuard(hr.is_ok());

        let h = ShellExecuteW(
            None,
            PCWSTR(wide_op.as_ptr()),
            PCWSTR(wide_uri.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if (h.0 as isize) <= 32 {
            return Err(PlatformError::Win32(format!(
                "打开 Windows 默认应用设置页失败 (code={})",
                h.0 as isize
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn set_reg_sz(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    name: &str,
    value: &str,
) -> Result<(), PlatformError> {
    use windows::Win32::System::Registry::{
        HKEY, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegSetValueExW,
    };
    use windows::core::PCWSTR;

    let sub_w = to_wide(subkey);
    let name_w = to_wide(name);
    let val_w = to_wide(value);
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2) };

    unsafe {
        let mut hkey = HKEY::default();
        let st = RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if st.is_err() {
            return Err(PlatformError::Win32(format!(
                "RegCreateKeyExW({subkey}) failed: {st:?}"
            )));
        }
        let name_ptr = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(name_w.as_ptr())
        };
        let st2 = RegSetValueExW(hkey, name_ptr, Some(0), REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
        if st2.is_err() {
            return Err(PlatformError::Win32(format!(
                "RegSetValueExW({subkey}\\{name}) failed: {st2:?}"
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn set_reg_none(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    name: &str,
) -> Result<(), PlatformError> {
    use windows::Win32::System::Registry::{
        HKEY, KEY_WRITE, REG_NONE, REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW,
        RegSetValueExW,
    };
    use windows::core::PCWSTR;

    let sub_w = to_wide(subkey);
    let name_w = to_wide(name);
    unsafe {
        let mut hkey = HKEY::default();
        let st = RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if st.is_err() {
            return Err(PlatformError::Win32(format!(
                "RegCreateKeyExW({subkey}) failed: {st:?}"
            )));
        }
        let st2 = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), Some(0), REG_NONE, Some(&[]));
        let _ = RegCloseKey(hkey);
        if st2.is_err() {
            return Err(PlatformError::Win32(format!(
                "RegSetValueExW({subkey}\\{name}) failed: {st2:?}"
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn read_reg_sz(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    name: &str,
) -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::PCWSTR;

    let sub_w = to_wide(subkey);
    let name_w = to_wide(name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut buf_bytes = 0u32;
        let name_ptr = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(name_w.as_ptr())
        };
        if RegGetValueW(
            hkey,
            PCWSTR::null(),
            name_ptr,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut buf_bytes),
        )
        .is_err()
            || buf_bytes < 2
        {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut wide = vec![0u16; (buf_bytes as usize).div_ceil(2)];
        let ok = RegGetValueW(
            hkey,
            PCWSTR::null(),
            name_ptr,
            RRF_RT_REG_SZ,
            None,
            Some(wide.as_mut_ptr() as *mut _),
            Some(&mut buf_bytes),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok {
            return None;
        }
        while wide.last() == Some(&0) {
            wide.pop();
        }
        String::from_utf16(&wide).ok()
    }
}

#[cfg(windows)]
fn delete_reg_value(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    name: &str,
) -> Result<(), PlatformError> {
    use windows::Win32::System::Registry::{
        HKEY, KEY_WRITE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    };
    use windows::core::PCWSTR;

    let sub_w = to_wide(subkey);
    let name_w = to_wide(name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_WRITE, &mut hkey).is_ok() {
            let name_ptr = if name.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(name_w.as_ptr())
            };
            let _ = RegDeleteValueW(hkey, name_ptr);
            let _ = RegCloseKey(hkey);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn delete_reg_tree(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Result<(), PlatformError> {
    use windows::Win32::System::Registry::RegDeleteTreeW;
    use windows::core::PCWSTR;

    let sub_w = to_wide(subkey);
    unsafe {
        let _ = RegDeleteTreeW(root, PCWSTR(sub_w.as_ptr()));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn register_file_associations_with_app_id(
    _app_id: &str,
    _exe_path: &Path,
    exts: &[&str],
    _scope: AssociationScope,
) -> Result<usize, PlatformError> {
    Ok(exts.len())
}

#[cfg(not(windows))]
pub fn unregister_file_associations_with_app_id(
    _app_id: &str,
    _exts: &[&str],
    _scope: AssociationScope,
) -> Result<(), PlatformError> {
    Ok(())
}

#[cfg(not(windows))]
pub fn query_association_status(exts: &[&str]) -> Vec<ExtensionAssocStatus> {
    query_association_status_with_app_id(DEFAULT_APP_ID, exts)
}

#[cfg(not(windows))]
pub fn query_association_status_with_app_id(
    _app_id: &str,
    exts: &[&str],
) -> Vec<ExtensionAssocStatus> {
    exts.iter()
        .map(|e| ExtensionAssocStatus {
            ext: (*e).to_owned(),
            registered: false,
            is_default: false,
            current_handler: "未设置".into(),
        })
        .collect()
}

#[cfg(not(windows))]
pub fn open_windows_default_apps_page(_scope: AssociationScope) -> Result<(), PlatformError> {
    Ok(())
}
