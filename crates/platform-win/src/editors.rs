//! External photo editor discovery and direct safe launching ("打开方式" dropdown).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::PlatformError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalEditor {
    pub name: String,
    pub exe_path: PathBuf,
    pub is_pro_raw_editor: bool,
}

pub fn discover_installed_editors(custom_editor: Option<&Path>) -> Vec<ExternalEditor> {
    let mut found = Vec::new();

    if let Some(custom) = custom_editor
        && custom.is_file()
    {
        let name = custom
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("自定义编辑器")
            .to_owned();
        found.push(ExternalEditor {
            name: format!("{name} (自定义)"),
            exe_path: custom.to_path_buf(),
            is_pro_raw_editor: true,
        });
    }

    let candidates: &[(&str, &[&str], bool)] = &[
        (
            "Adobe Lightroom Classic",
            &[r"C:\Program Files\Adobe\Adobe Lightroom Classic\Lightroom.exe"],
            true,
        ),
        (
            "Adobe Photoshop",
            &[
                r"C:\Program Files\Adobe\Adobe Photoshop 2026\Photoshop.exe",
                r"C:\Program Files\Adobe\Adobe Photoshop 2025\Photoshop.exe",
                r"C:\Program Files\Adobe\Adobe Photoshop 2024\Photoshop.exe",
            ],
            true,
        ),
        (
            "Capture One",
            &[r"C:\Program Files\Capture One\Capture One\CaptureOne.exe"],
            true,
        ),
        (
            "darktable",
            &[r"C:\Program Files\darktable\bin\darktable.exe"],
            true,
        ),
        (
            "RawTherapee",
            &[r"C:\Program Files\RawTherapee\rawtherapee.exe"],
            true,
        ),
        (
            "Affinity Photo",
            &[r"C:\Program Files\Affinity\Photo 2\Photo.exe"],
            true,
        ),
        (
            "GIMP",
            &[
                r"C:\Program Files\GIMP 3\bin\gimp-3.exe",
                r"C:\Program Files\GIMP 2\bin\gimp-2.10.exe",
            ],
            false,
        ),
        (
            "Paint.NET",
            &[r"C:\Program Files\paint.net\paintdotnet.exe"],
            false,
        ),
        ("画图 (Paint)", &[r"C:\Windows\System32\mspaint.exe"], false),
    ];

    for (name, paths, is_pro) in candidates {
        for p in *paths {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                if !found.iter().any(|e| e.exe_path == pb) {
                    found.push(ExternalEditor {
                        name: (*name).to_owned(),
                        exe_path: pb,
                        is_pro_raw_editor: *is_pro,
                    });
                }
                break;
            }
        }
    }

    found
}

pub fn launch_editor(editor: &ExternalEditor, target: &Path) -> Result<(), PlatformError> {
    if !editor.exe_path.is_file() {
        return Err(PlatformError::Win32(format!(
            "外部编辑器不存在: {}",
            editor.exe_path.display()
        )));
    }
    Command::new(&editor.exe_path).arg(target).spawn()?;
    Ok(())
}

pub fn open_windows_open_with_dialog(target: &Path) -> Result<(), PlatformError> {
    #[cfg(windows)]
    {
        Command::new("rundll32.exe")
            .arg("shell32.dll,OpenAs_RunDLL")
            .arg(target)
            .spawn()?;
    }
    #[cfg(not(windows))]
    {
        let _ = target;
    }
    Ok(())
}
