use std::{env, path::PathBuf, process::Command};

fn main() {
    for name in ["P4_CLANG", "P4_LLVM_AR", "P4_BEARSSL"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    println!("cargo:rerun-if-changed=engine.c");
    let bare = env::var("CARGO_CFG_TARGET_OS").unwrap() == "none";
    let root = PathBuf::from(env::var_os("P4_BEARSSL").expect("run inside nix develop"));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut cc;
    if bare {
        cc = Command::new(env::var_os("P4_CLANG").unwrap());
        cc.args([
            "--target=riscv32-unknown-none-elf",
            "-march=rv32imafc",
            "-mabi=ilp32f",
            "-ffreestanding",
            "-DP4_BARE",
        ])
        .arg("-I")
        .arg(root.join("rv32"));
    } else {
        cc = Command::new("cc");
    }
    let object = out.join("engine.o");
    assert!(
        cc.args(["-Os", "-fno-strict-aliasing", "-Wall", "-Werror", "-I"])
            .arg(root.join("inc"))
            .args(["-c", "engine.c", "-o"])
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(env::var_os("P4_LLVM_AR").unwrap())
            .arg("crs")
            .arg(out.join("libp4_engine.a"))
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!(
        "cargo:rustc-link-search=native={}",
        root.join(if bare { "rv32" } else { "host" }).display()
    );
    println!("cargo:rustc-link-lib=static=p4_engine");
    println!("cargo:rustc-link-lib=static=bearssl");
}
