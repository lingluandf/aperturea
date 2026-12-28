//! Keyboard shortcut definitions and user-facing legend.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    NextImage,
    PrevImage,
    FirstImage,
    LastImage,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ZoomActual,
    RotateCw,
    RotateCcw,
    FlipHorizontal,
    FlipVertical,
    ResetTransform,
    ToggleLayer,
    ToggleTrueRaw,
    ToggleFilmstrip,
    ToggleInspector,
    ToggleFocusPeaking,
    ToggleClippingWarning,
    ToggleCompare2Up,
    ToggleSlideshow,
    ToggleTheme,
    ToggleFullscreen,
    DeleteToTrash,
    RenameFile,
    CopyImageToClipboard,
    OpenSettings,
    OpenFileDialog,
    ToggleShortcutsHelp,
    DismissOverlay,
}

#[derive(Clone, Copy, Debug)]
pub struct ShortcutBinding {
    pub action: Action,
    pub keys: &'static str,
    pub label: &'static str,
}

pub fn default_bindings() -> Vec<ShortcutBinding> {
    vec![
        ShortcutBinding { action: Action::PrevImage, keys: "←", label: "上一张图片" },
        ShortcutBinding { action: Action::NextImage, keys: "→", label: "下一张图片" },
        ShortcutBinding { action: Action::ZoomFit, keys: "0 / 双击", label: "适应窗口" },
        ShortcutBinding { action: Action::ZoomActual, keys: "1 / 中键", label: "100% 原始像素" },
        ShortcutBinding { action: Action::ZoomIn, keys: "+ / 滚轮上", label: "放大" },
        ShortcutBinding { action: Action::ZoomOut, keys: "- / 滚轮下", label: "缩小" },
        ShortcutBinding { action: Action::RotateCw, keys: "R / Ctrl+R", label: "顺时针旋转 90°" },
        ShortcutBinding { action: Action::RotateCcw, keys: "Shift+R", label: "逆时针旋转 90°" },
        ShortcutBinding { action: Action::FlipHorizontal, keys: "H", label: "水平镜像" },
        ShortcutBinding { action: Action::FlipVertical, keys: "V", label: "垂直翻转" },
        ShortcutBinding { action: Action::ResetTransform, keys: "Ctrl+0", label: "重置变换" },
        ShortcutBinding { action: Action::ToggleLayer, keys: "Space / T", label: "切换 JPG / RAW 预览 / 真 RAW" },
        ShortcutBinding { action: Action::ToggleInspector, keys: "I", label: "EXIF 与直方图抽屉" },
        ShortcutBinding { action: Action::ToggleFilmstrip, keys: "G", label: "展开/收起胶片条" },
        ShortcutBinding { action: Action::ToggleFocusPeaking, keys: "P", label: "焦点峰值热力图" },
        ShortcutBinding { action: Action::ToggleClippingWarning, keys: "E", label: "高光/暗部溢出警示" },
        ShortcutBinding { action: Action::ToggleCompare2Up, keys: "C", label: "2-Up 双图同步对比" },
        ShortcutBinding { action: Action::ToggleSlideshow, keys: "F5", label: "幻灯片播放" },
        ShortcutBinding { action: Action::ToggleTheme, keys: "L", label: "切换深色/浅色主题" },
        ShortcutBinding { action: Action::ToggleFullscreen, keys: "F11", label: "全屏" },
        ShortcutBinding { action: Action::RenameFile, keys: "F2", label: "重命名" },
        ShortcutBinding { action: Action::DeleteToTrash, keys: "Del", label: "移入回收站" },
        ShortcutBinding { action: Action::CopyImageToClipboard, keys: "Ctrl+C", label: "复制图片到剪贴板" },
        ShortcutBinding { action: Action::OpenSettings, keys: "Ctrl+,", label: "偏好设置" },
        ShortcutBinding { action: Action::ToggleShortcutsHelp, keys: "F1 / ?", label: "快捷键速查" },
        ShortcutBinding { action: Action::DismissOverlay, keys: "Esc", label: "关闭弹窗 / 退出全屏" },
    ]
}
