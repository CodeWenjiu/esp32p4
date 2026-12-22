fn main() {
    println!("cargo:rerun-if-changed=mini.x");
    println!("cargo:rustc-link-arg-examples=-Tdefmt.x");
    println!("cargo:rustc-link-arg-examples=-Tlinkall.x");
    println!(
        "cargo:rustc-link-arg-bins=-T{}/mini.x",
        env!("CARGO_MANIFEST_DIR")
    );
}
