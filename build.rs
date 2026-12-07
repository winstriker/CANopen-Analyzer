fn main() {
    // The icon Windows shows for the .exe (Explorer, taskbar)
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/windows.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
