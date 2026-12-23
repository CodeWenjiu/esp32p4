//! Strict reader for local, independently supplied U02C headers or raw files.
use std::{fmt, fs::File, io::Read, path::Path};

use miette::{Context, IntoDiagnostic, Result};
use wireless::aic8800::boot::combo::{SDIO_REFERENCE, rehearse};

pub(crate) const WIFI: [&str; 4] = [
    "fmacfw_cinit_8800d80n_u02c",
    "fmacfw_patch_8800d80n_u02c",
    "fmacfw_patch_tbl_8800d80n_u02c",
    "fmacfw_calib_8800d80n_u02c",
];
pub(crate) const BT: [&str; 4] = [
    "fw_adid_8800d80n_u02c",
    "fw_patch_8800d80n_u02c",
    "fw_patch_table_8800d80n_u02c",
    "fw_patch_8800d80n_u02c_ext0",
];

const MAX_HEADER: usize = 1 << 20;

#[derive(Debug, PartialEq, Eq)]
struct ParseError {
    line: usize,
    reason: &'static str,
}

impl ParseError {
    fn at(line: usize, reason: &'static str) -> Self {
        Self { line, reason }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.reason)
    }
}

fn single_token<'a>(
    line: &'a str,
    keyword: &str,
    line_no: usize,
    reason: &'static str,
) -> std::result::Result<&'a str, ParseError> {
    let mut parts = line.split_ascii_whitespace();
    if parts.next() != Some(keyword) {
        return Err(ParseError::at(line_no, reason));
    }
    let value = parts
        .next()
        .ok_or_else(|| ParseError::at(line_no, reason))?;
    if parts.next().is_some() {
        return Err(ParseError::at(line_no, reason));
    }
    Ok(value)
}

fn is_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn parse_literal(line: &str) -> Option<u32> {
    let digits = line.strip_prefix("0x")?.strip_suffix(',')?;
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

fn parse_header(name: &str, input: &[u8]) -> std::result::Result<Vec<u8>, ParseError> {
    if input.len() > MAX_HEADER {
        return Err(ParseError::at(1, "header exceeds 1 MiB limit"));
    }
    let text =
        std::str::from_utf8(input).map_err(|_| ParseError::at(1, "header is not valid UTF-8"))?;
    if !text.is_ascii() {
        return Err(ParseError::at(1, "header contains non-ASCII bytes"));
    }
    let lines: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .map(|(index, raw)| {
            (
                index + 1,
                raw.trim_matches(|c: char| c.is_ascii_whitespace()),
            )
        })
        .filter(|(_, line)| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err(ParseError::at(1, "empty header"));
    }

    let mut at = 0;
    let mut guarded = false;
    let (first_no, first) = lines[0];
    if first.split_ascii_whitespace().next() == Some("#ifndef") {
        let guard = single_token(first, "#ifndef", first_no, "expected `#ifndef GUARD`")?;
        if !is_identifier(guard) {
            return Err(ParseError::at(first_no, "invalid include guard"));
        }
        let &(define_no, define) = lines
            .get(1)
            .ok_or_else(|| ParseError::at(first_no, "missing include guard #define"))?;
        let defined = single_token(
            define,
            "#define",
            define_no,
            "expected `#define GUARD` for include guard",
        )?;
        if defined != guard {
            return Err(ParseError::at(define_no, "include guard does not match"));
        }
        guarded = true;
        at = 2;
    }

    if let Some(&(line_no, line)) = lines.get(at)
        && line.split_ascii_whitespace().next() == Some("#include")
    {
        let target = single_token(line, "#include", line_no, "expected `#include <stdint.h>`")?;
        if target != "<stdint.h>" {
            return Err(ParseError::at(line_no, "expected `#include <stdint.h>`"));
        }
        at += 1;
    }

    let &(decl_no, declaration) = lines
        .get(at)
        .ok_or_else(|| ParseError::at(lines[0].0, "missing firmware array declaration"))?;
    let expected = format!("{name}[]");
    let mut parts = declaration.split_ascii_whitespace();
    if parts.next() != Some("static")
        || parts.next() != Some("const")
        || parts.next() != Some("uint32_t")
        || parts.next() != Some(expected.as_str())
        || parts.next() != Some("=")
        || parts.next().is_some()
    {
        return Err(ParseError::at(
            decl_no,
            "expected `static const uint32_t NAME[] =`",
        ));
    }
    at += 1;

    let &(brace_no, brace) = lines
        .get(at)
        .ok_or_else(|| ParseError::at(decl_no, "missing `{`"))?;
    if brace != "{" {
        return Err(ParseError::at(brace_no, "expected `{`"));
    }
    at += 1;

    let mut data = Vec::new();
    loop {
        let &(line_no, line) = lines
            .get(at)
            .ok_or_else(|| ParseError::at(decl_no, "unterminated array"))?;
        if line == "};" {
            at += 1;
            break;
        }
        let word = parse_literal(line).ok_or_else(|| {
            ParseError::at(line_no, "expected `0x` u32 literal with trailing comma")
        })?;
        data.extend_from_slice(&word.to_le_bytes());
        at += 1;
    }
    if data.is_empty() {
        return Err(ParseError::at(decl_no, "array is empty"));
    }

    if guarded {
        let &(line_no, line) = lines
            .get(at)
            .ok_or_else(|| ParseError::at(decl_no, "missing `#endif`"))?;
        if line != "#endif" {
            return Err(ParseError::at(line_no, "expected `#endif`"));
        }
        at += 1;
    }
    if let Some(&(line_no, _)) = lines.get(at) {
        return Err(ParseError::at(line_no, "unexpected content after array"));
    }
    Ok(data)
}

fn load(dir: &Path, name: &str, extension: &str) -> Result<Vec<u8>> {
    let path = dir.join(format!("{name}.{extension}"));
    if !path.is_file() {
        return Err(miette::miette!("{} is not a regular file", path.display()));
    }
    let file = File::open(&path)
        .into_diagnostic()
        .wrap_err_with(|| format!("open firmware file {}", path.display()))?;
    let metadata = file
        .metadata()
        .into_diagnostic()
        .wrap_err_with(|| format!("inspect firmware file {}", path.display()))?;
    if !metadata.is_file() {
        return Err(miette::miette!("{} is not a regular file", path.display()));
    }
    let mut bytes = Vec::new();
    let limit = if extension == "h" {
        MAX_HEADER
    } else {
        wireless::aic8800::boot::combo::BUNDLE_SIZE
    };
    let mut reader = file.take((limit + 1) as u64);
    reader
        .read_to_end(&mut bytes)
        .into_diagnostic()
        .wrap_err_with(|| format!("read firmware file {}", path.display()))?;
    if bytes.len() > limit {
        return Err(miette::miette!(
            "{} exceeds the {limit} byte limit",
            path.display()
        ));
    }
    if extension == "h" {
        parse_header(name, &bytes).map_err(|e| miette::miette!("{}: {e}", path.display()))
    } else {
        Ok(bytes)
    }
}

fn load_all(dir: &Path) -> Result<[[Vec<u8>; 4]; 2]> {
    // Pick one representation for the entire release. Never fall back from
    // malformed headers to binaries, or fill holes from a different set.
    let mut extension = None;
    let mut group = |names: [&str; 4]| -> Result<[Vec<u8>; 4]> {
        let mut parts = [const { Vec::new() }; 4];
        for (part, name) in parts.iter_mut().zip(names) {
            let exists = |ext: &str| {
                dir.join(format!("{name}.{ext}"))
                    .try_exists()
                    .into_diagnostic()
            };
            let ext = match (exists("h")?, exists("bin")?) {
                (true, false) => "h",
                (false, true) => "bin",
                (true, true) => {
                    return Err(miette::miette!(
                        "ambiguous {name}: both .h and .bin present"
                    ));
                }
                (false, false) => {
                    return Err(miette::miette!(
                        "missing {name}.h or .bin in {}",
                        dir.display()
                    ));
                }
            };
            if *extension.get_or_insert(ext) != ext {
                return Err(miette::miette!("mixed .h and .bin firmware at {name}"));
            }
            *part = load(dir, name, ext)?;
        }
        Ok(parts)
    };
    Ok([group(WIFI)?, group(BT)?])
}

/// Verify each component boundary before concatenation. Never reopen files
/// between verification and transmission; the P4 checks the bundle again.
pub(crate) fn bundle(dir: &Path) -> Result<Vec<u8>> {
    let [wifi, bt] = load_all(dir)?;
    wireless::aic8800::boot::combo::Images::new(
        wifi.each_ref().map(Vec::as_slice),
        bt.each_ref().map(Vec::as_slice),
    )
    .map_err(|err| miette::miette!("invalid combo firmware: {err:?}"))?;
    Ok(wifi.into_iter().chain(bt).flatten().collect())
}

pub(crate) fn run(dir: &Path) -> Result<()> {
    let [wifi, bt] = load_all(dir)?;
    // The offline transport models time rather than waiting on real I/O.
    let mut run = std::pin::pin!(rehearse(
        wifi.each_ref().map(Vec::as_slice),
        bt.each_ref().map(Vec::as_slice),
    ));
    let std::task::Poll::Ready(result) = std::future::Future::poll(
        run.as_mut(),
        &mut std::task::Context::from_waker(std::task::Waker::noop()),
    ) else {
        return Err(miette::miette!("offline simulation requested external I/O"));
    };
    let (report, stats) = result.map_err(|e| miette::miette!("combo check failed: {e:?}"))?;
    println!("SiFli U02C: all eight payloads and both tables verified");
    println!("BT patch version: {}", report.version);
    println!(
        "BT table addresses: adid={:#010x} patch={:#010x} ext0={:#010x}",
        report.adid, report.patch, report.ext0
    );
    let table = report.settings;
    let sdio = SDIO_REFERENCE;
    println!("BT settings: embedded defaults -> SiFli SDIO reference (not applied)");
    for (field, embedded, reference) in [
        ("mode (COANT)", table.mode, sdio.mode),
        ("port (mailbox)", table.port, sdio.port),
        ("UART baud", table.uart_baud, sdio.uart_baud),
        (
            "UART flow control",
            table.uart_flow_control,
            sdio.uart_flow_control,
        ),
        ("low power", table.low_power, sdio.low_power),
        ("TX power", table.tx_power, sdio.tx_power),
    ] {
        if embedded != reference {
            println!("  {field}: {embedded:#x} -> {reference:#x}");
        }
    }
    println!(
        "Simulated ROM -> FullMAC -> HCI: {} blocks ({} bytes), {} word writes, {} starts, {} HCI commands",
        stats.blocks, stats.bytes, stats.words, stats.starts, stats.commands
    );
    println!(
        "Offline only: no upload. This does not establish SDIO HCI support, board compatibility or authorization."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "fw_adid_8800d80n_u02c";

    #[test]
    fn local_sets_use_one_format_and_the_same_release_checks() {
        use std::fs;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("p4-combo-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = |name: &str, ext: &str| dir.join(format!("{name}.{ext}"));
        let groups = [WIFI, BT];
        let names = || groups.as_flattened().iter().copied().enumerate();
        for (i, name) in names() {
            fs::write(path(name, "bin"), [i as u8, 0, 0xff, 0x80]).unwrap();
        }
        let binaries = load_all(&dir).unwrap();
        for (i, bytes) in binaries.iter().flatten().enumerate() {
            assert_eq!(bytes, &[i as u8, 0, 0xff, 0x80]);
        }
        assert!(bundle(&dir).unwrap_err().to_string().contains("Size"));
        for (i, name) in names().rev() {
            let header = format!("static const uint32_t {name}[] =\n{{\n0x80ff00{i:02x},\n}};\n");
            fs::write(path(name, "h"), header).unwrap();
            if i == 7 {
                assert!(
                    load_all(&dir)
                        .unwrap_err()
                        .to_string()
                        .contains("ambiguous")
                );
            }
            fs::remove_file(path(name, "bin")).unwrap();
            if i == 7 {
                assert!(load_all(&dir).unwrap_err().to_string().contains("mixed"));
            }
        }
        assert_eq!(load_all(&dir).unwrap(), binaries);
        fs::remove_file(path(NAME, "h")).unwrap();
        assert!(load_all(&dir).unwrap_err().to_string().contains("missing"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_strict_header_to_little_endian_words() {
        let header = format!(
            "#ifndef __{0}__\n#define __{0}__\n\n#include <stdint.h>\n\nstatic const uint32_t {1}[] =\n{{\n    0x00000001,\n    0x80000000,\n    0xdeadBEEF,\n}};\n#endif\n",
            NAME.to_ascii_uppercase(),
            NAME
        );
        let mut expected = Vec::new();
        for word in [1u32, 0x8000_0000, 0xdead_beef] {
            expected.extend_from_slice(&word.to_le_bytes());
        }
        assert_eq!(parse_header(NAME, header.as_bytes()).unwrap(), expected);

        let minimal = format!("static const uint32_t {NAME}[] =\n{{\n0x0,\n}};\n");
        assert_eq!(
            parse_header(NAME, minimal.as_bytes()).unwrap(),
            0u32.to_le_bytes()
        );
    }

    #[test]
    fn rejects_non_strict_headers() {
        let good = format!("static const uint32_t {NAME}[] =\n{{\n0x1,\n}};\n");
        assert!(parse_header(NAME, good.as_bytes()).is_ok());
        let cases = [
            good.replace("0x1,", "1,"),
            good.replace("0x1,", "0x100000000,"),
            good.replace("0x1,", "0x1"),
            good.replace("0x1,", "0x1, 0x2,"),
            good.replace("0x1,", "0x1, // comment"),
            good.replace(NAME, "wrong"),
            good.replace("static const", "static"),
            good.replace("};\n", ""),
            good.replace("0x1,\n", ""),
            format!("#ifndef G\n#define H\n{good}#endif\n"),
            format!("{good}#endif\n"),
        ];
        for case in cases {
            assert!(parse_header(NAME, case.as_bytes()).is_err(), "{case}");
        }
        assert!(parse_header(NAME, "é".as_bytes()).is_err());
        let oversized = vec![b' '; MAX_HEADER + 1];
        assert!(parse_header(NAME, &oversized).is_err());
    }
}
