//! Embeds the app icon and Windows version information into the exe.

fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set(
            "FileDescription",
            "DiskScope - disk health and S.M.A.R.T. viewer",
        )
        .set("ProductName", "DiskScope")
        .set("LegalCopyright", "MIT License")
        // Resource ID 1: also picked up by GPUI for the window/taskbar icon.
        .set_icon("assets/diskscope.ico");
        println!("cargo:rerun-if-changed=assets/diskscope.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed Windows resources: {e}");
        }
    }
}
