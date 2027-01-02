fn main() {
    #[cfg(windows)]
    {
        let ico_rel = "../../assets/icons/aperturea.ico";
        println!("cargo:rerun-if-changed={ico_rel}");
        let ico = std::path::Path::new(ico_rel);
        if ico.exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(ico.to_str().expect("valid UTF-8 icon path"));
            res.set("ProductName", "Aperturea");
            res.set("FileDescription", "Aperturea 图片查看器");
            res.set("CompanyName", "Aperturea 开发团队");
            res.set("OriginalFilename", "lumaview.exe");
            res.set("InternalName", "Aperturea");
            res.set("LegalCopyright", "Copyright (C) Aperturea 开发团队");
            res.compile()
                .expect("failed to compile Windows icon/version resource");
        }
    }
}
