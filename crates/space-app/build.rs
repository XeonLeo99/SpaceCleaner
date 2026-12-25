fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/spacecleaner.ico");
        res.set("ProductName", "SpaceCleaner");
        res.set(
            "FileDescription",
            "SpaceCleaner - Windows Disk Analyzer & AI Cleaner",
        );
        if let Err(e) = res.compile() {
            println!("cargo:warning=failed to embed Windows icon resource: {e}");
        }
    }
}
