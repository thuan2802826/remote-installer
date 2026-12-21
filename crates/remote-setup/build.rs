fn main() {
    // Version/icon resources only exist on Windows targets; this also
    // lets `cargo check` run on Linux for the cross-platform logic.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let _ = embed_resource::compile("resource.rc", embed_resource::NONE);
    }
}
