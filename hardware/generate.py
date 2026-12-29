"""Build the backplate in isolation; never apply generated changes to hardware/eda."""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import zipfile
from pathlib import Path

from kicad import place, read_board, require

ROOT = Path(__file__).resolve().parent
BUILD = ROOT / "build"
BOARD = Path("eda/ESP32P4.kicad_pcb")


def run(*args, cwd=ROOT, **kwargs):
    return subprocess.run(args, check=True, cwd=cwd, **kwargs)


def generate(work, compare):
    plan = json.loads(
        run(
            "cargo",
            "run",
            "--locked",
            "--quiet",
            "--target",
            "host-tuple",
            "-p",
            "pcb-bridge",
            "--",
            "layout.toml",
            stdout=subprocess.PIPE,
        ).stdout
    )
    for name in ("pcb.toml", "ESP32P4.zen"):
        shutil.copyfile(name, work / name)
    run("pcb", "build", "--offline", "-D", "warnings", "ESP32P4.zen", cwd=work)
    run("pcb", "layout", "--offline", "--no-open", "ESP32P4.zen", cwd=work)
    place(work / BOARD, plan)
    run("pcb", "layout", "--offline", "--check", "ESP32P4.zen", cwd=work)
    run("kicad-cli", "pcb", "drc", "--exit-code-violations", "-o", "drc.rpt", BOARD, cwd=work)
    data = read_board(work / BOARD, plan)
    if compare:
        run("pcb", "fmt", "--check", "ESP32P4.zen")
        run("pcb", "layout", "--offline", "--check", "ESP32P4.zen")
        saved = read_board(BOARD, plan)
        for field in ("pads", "lines", "texts"):
            require(
                data[field] == saved[field], f"{field}: generated and saved KiCad layouts differ"
            )
        print("Saved KiCad layout matches the generated board.")
    (work / "board.json").write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")


def package(work):
    shutil.copyfile("jlc/index.ts", work / "index.ts")
    run(
        "tsc",
        "--noEmit",
        "--strict",
        "--skipLibCheck",
        "--resolveJsonModule",
        "--target",
        "es2022",
        "--module",
        "esnext",
        "--moduleResolution",
        "bundler",
        os.environ["JLC_API_TYPES"],
        "index.ts",
        cwd=work,
    )
    run(
        "esbuild",
        "index.ts",
        "--bundle",
        "--platform=browser",
        "--format=iife",
        "--global-name=edaEsbuildExportName",
        "--target=es2020",
        "--outfile=dist/index.js",
        cwd=work,
    )
    run("node", "jlc/check.mjs", work / "dist/index.js", work / "board.json")
    with zipfile.ZipFile(work / "ESP32P4.eext", "w", zipfile.ZIP_DEFLATED) as archive:
        archive.write("jlc/extension.json", "extension.json")
        archive.write(work / "dist/index.js", "dist/index.js")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["kicad", "jlc", "check"])
    mode = parser.parse_args().mode
    os.chdir(ROOT)
    BUILD.mkdir(exist_ok=True)
    # Zener recursively discovers pcb.toml, including nested build directories.
    staging = ROOT.parent / "target"
    staging.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="pcb-", dir=staging) as temp:
        work = Path(temp)
        generate(work, mode == "check")
        outputs = ["board.json", "drc.rpt"]
        if mode != "kicad":
            package(work)
            outputs.append("ESP32P4.eext")
        # Only publish verified outputs. The KiCad copy uses embedded footprints.
        for path in [*outputs, BOARD, BOARD.with_suffix(".kicad_pro"), Path("eda/fp-lib-table")]:
            dest = BUILD / path
            dest.parent.mkdir(exist_ok=True)
            (work / path).replace(dest)
            print(dest.relative_to(ROOT.parent))
        stdlib = BUILD / ".pcb/stdlib"
        stdlib.parent.mkdir(exist_ok=True)
        if stdlib.is_symlink():
            stdlib.unlink()
        stdlib.symlink_to((work / ".pcb/stdlib").resolve(strict=True), target_is_directory=True)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, subprocess.CalledProcessError) as exc:
        raise SystemExit(str(exc)) from exc
