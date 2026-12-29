fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("app.ico");
        res.set("ProductName", "Anti-Deadzone Manager");
        res.set("FileDescription", "Anti-Deadzone Manager");
        res.set("OriginalFilename", "Anti-Deadzone Manager.exe");
        res.compile().expect("failed to compile Windows resource");
        // Embed requireAdministrator on release builds so manual launches always run elevated
        // (Scheduled Task with RunLevel: Highest still launches silently without a UAC prompt).
        // Kept out of debug builds so `cargo test` runs un-elevated.
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            println!("cargo:rustc-link-arg-bin=Anti-Deadzone-Manager=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-bin=Anti-Deadzone-Manager=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'");
        }
    }
}
