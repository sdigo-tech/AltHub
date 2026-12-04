fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=resources/app.rc");
        println!("cargo:rerun-if-changed=resources/app.manifest");
        println!("cargo:rerun-if-changed=assets/icons");
        embed_resource::compile("resources/app.rc", embed_resource::NONE);
    }
}
