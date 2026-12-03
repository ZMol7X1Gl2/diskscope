//! Embeds Windows version information (file Properties → Details) into the exe.

fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set(
            "FileDescription",
            "DiskScope - disk health and S.M.A.R.T. viewer",
        )
        .set("ProductName", "DiskScope")
        .set("LegalCopyright", "MIT License");
        // An icon can be added later with `res.set_icon("assets/diskscope.ico")`.
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed Windows resources: {e}");
        }
    }
}
