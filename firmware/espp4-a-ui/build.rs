fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
            println!("cargo:rerun-if-changed=slint-ram.x");
            println!("cargo:rustc-link-arg-bins=-T{dir}/slint-ram.x");
        }
        println!("cargo:rustc-link-arg-bins=-Tlinkall.x");
    }
    println!("cargo:rerun-if-env-changed=SLINT_DEFAULT_FONT");
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer);
    slint_build::compile_with_config("src/screens.slint", config).expect("compile Slint screens");
}
