#[path = "build/course_font.rs"]
mod course_font;

fn main() {
    for name in ["SLINT_DEFAULT_FONT", "SLINT_FONT_PATH"] {
        println!("cargo:rerun-if-env-changed={name}");
        let paths = std::env::var_os(name).unwrap_or_else(|| {
            panic!("missing {name}: run inside `nix develop` for Latin and Chinese fonts")
        });
        for path in std::env::split_paths(&paths) {
            assert!(path.exists(), "invalid {name}: {}", path.display());
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    course_font::generate();
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer);
    slint_build::compile_with_config("src/home.slint", config).expect("compile Slint screens");
}
