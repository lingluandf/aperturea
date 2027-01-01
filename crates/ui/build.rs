fn main() {
    #[cfg(windows)]
    {
        let ico = std::path::Path::new("../../assets/icons/aperturea.ico");
        if ico.exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(ico.to_str().unwrap_or(""));
            res.set("ProductName", "Aperturea");
            res.set("FileDescription", "Aperturea Ultra-Fast Camera RAW & Photo Viewer");
            let _ = res.compile();
        }
    }
}
