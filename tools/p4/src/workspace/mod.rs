//! Cargo owns the output layout. Only use the executable from the requested build.
pub(crate) mod board;

use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

use miette::{Context, IntoDiagnostic, Result, ensure};
use serde::Deserialize;

use crate::workspace::board::{Catalog, Target};

fn cargo(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("cargo")
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .into_diagnostic()
        .wrap_err("start cargo")?;
    ensure!(
        output.status.success(),
        "cargo {} failed: {}",
        args[0],
        output.status
    );
    Ok(output.stdout)
}

pub fn catalog() -> Result<Catalog> {
    Catalog::parse(&cargo(&[
        "metadata",
        "--locked",
        "--no-deps",
        "--format-version=1",
    ])?)
}

pub fn build(target: &Target, release: bool) -> Result<PathBuf> {
    let kind = format!("--{}", target.kind);
    let mut args = vec![
        "build",
        "--locked",
        "--message-format=json-render-diagnostics",
        "--target",
        "riscv32imafc-unknown-none-elf",
        "-p",
        &target.package,
        &kind,
        &target.name,
    ];
    if release {
        args.push("--release");
    }
    executable(&cargo(&args)?, target)
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum Message {
    CompilerArtifact {
        package_id: String,
        target: ArtifactTarget,
        executable: Option<PathBuf>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct ArtifactTarget {
    name: String,
    kind: Vec<String>,
}

fn executable(output: &[u8], expected: &Target) -> Result<PathBuf> {
    let mut found = None;
    for line in output
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let message = serde_json::from_slice(line)
            .into_diagnostic()
            .wrap_err("invalid cargo build message")?;
        if let Message::CompilerArtifact {
            package_id,
            target,
            executable: Some(path),
        } = message
            && package_id == expected.package_id
            && target.name == expected.name
            && target.kind.contains(&expected.kind)
        {
            ensure!(
                found.is_none(),
                "ambiguous Cargo artifacts for {}",
                expected.name
            );
            found = Some(path);
        }
    }
    found.ok_or_else(|| {
        miette::miette!(
            "Cargo did not produce an executable for {}:{} in {}",
            expected.kind,
            expected.name,
            expected.package
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_exact_artifact_including_cached_and_custom_paths() {
        let expected = Target {
            package: "fw".into(),
            package_id: "id".into(),
            kind: "example".into(),
            name: "demo".into(),
            test: None,
        };
        let message = |id: &str, kind: &str, name: &str, path: Option<&str>| {
            serde_json::json!({"reason":"compiler-artifact", "package_id":id, "target":{"kind":[kind], "name":name},"executable":path,"fresh":true}).to_string()
        };
        let others = [
            message("other", "example", "demo", Some("wrong")),
            message("id", "bin", "demo", Some("wrong")),
            message("id", "example", "demo", None),
            message("id", "example", "other", Some("wrong")),
            r#"{"reason":"build-finished","success":true}"#.into(),
        ]
        .join("\n");
        let path = "/custom target/board/demo";
        let good = message("id", "example", "demo", Some(path));
        assert!(executable(others.as_bytes(), &expected).is_err());
        assert_eq!(
            executable(format!("{others}\n{good}\n").as_bytes(), &expected).unwrap(),
            PathBuf::from(path)
        );
        assert!(executable(format!("{good}\n{good}").as_bytes(), &expected).is_err());
        assert!(executable(b"not cargo json", &expected).is_err());
    }
}
