fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!("cargo:rustc-link-arg=-Tdefmt.x");
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
            println!("cargo:rerun-if-changed=ram-hot.x");
            println!("cargo:rustc-link-arg-bin=espp4-a-beat=-T{dir}/ram-hot.x");
        }
        println!("cargo:rustc-link-arg=-Tlinkall.x");
    }
}
