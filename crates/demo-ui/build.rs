fn main() {
    println!("cargo:rerun-if-env-changed=SLINT_DEFAULT_FONT");
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer);
    slint_build::compile_with_config("src/home.slint", config).expect("compile Slint screens");
}
