fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    println!("cargo:rerun-if-changed=mini.x");
    println!("cargo:rerun-if-changed=mini-ui.x");
    println!("cargo:rustc-link-arg-examples=-Tdefmt.x");
    println!("cargo:rustc-link-arg-examples=-Tlinkall.x");
    println!(
        "cargo:rustc-link-arg-bin=spotpear-mini-v1=-T{}/mini.x",
        env!("CARGO_MANIFEST_DIR")
    );
    println!("cargo:rustc-link-arg-bin=spotpear-mini-ui=-Tdefmt.x");
    println!(
        "cargo:rustc-link-arg-bin=spotpear-mini-ui=-T{}/mini-ui.x",
        env!("CARGO_MANIFEST_DIR")
    );
}
