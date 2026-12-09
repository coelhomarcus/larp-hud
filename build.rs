fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        // Resource ID 1 is also loaded at runtime for the tray icon.
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "larp-hud");
        res.set("FileDescription", "larp-hud performance overlay");
        res.compile().expect("failed to embed Windows resources");
    }
}
