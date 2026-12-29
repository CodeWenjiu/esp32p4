fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    profile("P4_MINI_WIFI_PROFILE", "wifi.profile", |record| {
        settings::WifiProfile::from_record(record).is_some()
    });
    profile("P4_MINI_COURSE_PROFILE", "course.profile", |record| {
        settings::course::Profile::from_record(record).is_some()
    });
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

fn profile(var: &str, name: &str, valid: impl FnOnce(&[u8]) -> bool) {
    println!("cargo:rerun-if-env-changed={var}");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut record = Vec::new();
    if let Some(path) = std::env::var_os(var) {
        let path = std::path::Path::new("../..").join(path);
        println!("cargo:rerun-if-changed={}", path.display());
        record = std::fs::read(path).unwrap_or_else(|e| panic!("read {var}: {e}"));
        assert!(valid(&record), "invalid sealed record in {var}");
    }
    std::fs::write(out.join(name), record).expect("stage sealed profile");
}
