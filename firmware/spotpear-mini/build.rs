fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    println!("cargo:rerun-if-changed=mini.x");
    println!("cargo:rustc-link-arg-examples=-Tdefmt.x");
    println!("cargo:rustc-link-arg-examples=-Tlinkall.x");
    println!(
        "cargo:rustc-link-arg-bins=-T{}/mini.x",
        env!("CARGO_MANIFEST_DIR")
    );
}
