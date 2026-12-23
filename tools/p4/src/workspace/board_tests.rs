use serde_json::{Value, json};

use super::*;

fn exe(name: &str, kind: &str) -> Value {
    json!({"name": name, "kind": [kind], "crate_types": ["bin"]})
}

fn pkg(id: &str, name: &str, board: Value, targets: Vec<Value>) -> Value {
    json!({"id": id, "name": name, "metadata": {"board": board}, "targets": targets})
}

fn ws(packages: Vec<Value>) -> Value {
    let members: Vec<Value> = packages.iter().map(|p| p["id"].clone()).collect();
    json!({
        "workspace_root": "/tmp/espp4-workspace",
        "target_directory": "/tmp/espp4-target",
        "workspace_members": members,
        "workspace_default_members": members.clone(),
        "packages": packages,
    })
}

fn parse(metadata: Value) -> miette::Result<Catalog> {
    let json = metadata.to_string();
    Catalog::parse(json.as_bytes())
}

fn names(catalog: &Catalog) -> Vec<&str> {
    catalog.boards.keys().map(String::as_str).collect()
}

fn target(package_id: &str, package: &str, kind: &str, name: &str) -> Target {
    Target {
        package: package.to_owned(),
        package_id: package_id.to_owned(),
        kind: kind.to_owned(),
        name: name.to_owned(),
        test: None,
    }
}

fn one() -> Value {
    let mut package = pkg(
        "w/one",
        "firmware-one",
        json!({"name": "one", "aliases": {"wifi": "example:one-probe"}}),
        vec![
            exe("firmware-one", "bin"),
            exe("one-probe", "example"),
            exe("probe", "example"),
        ],
    );
    package["default_run"] = json!("firmware-one");
    package
}

fn two() -> Value {
    let mut package = pkg(
        "w/two",
        "firmware-two",
        json!({"name": "two", "aliases": {"wifi": "example:two-probe"}}),
        vec![exe("firmware-two", "bin"), exe("two-probe", "example")],
    );
    package["default_run"] = json!("firmware-two");
    package
}

#[test]
fn resolves_aliases_defaults_prefix_and_workspace_members() {
    let catalog = parse(ws(vec![one(), two()])).unwrap();
    assert_eq!(names(&catalog), ["one", "two"]);
    assert!(valid_board_name("espp4-a"));
    assert!(!valid_board_name("bad name"));
    assert!(catalog.require_board("one").is_ok());
    assert!(catalog.require_board("missing").is_err());
    assert_eq!(
        catalog.resolve("one", "wifi").unwrap(),
        &target("w/one", "firmware-one", "example", "one-probe")
    );
    assert_eq!(catalog.resolve("two", "wifi").unwrap().name, "two-probe");
    assert_eq!(
        catalog.resolve("two", "example:probe").unwrap().name,
        "two-probe"
    );
    assert_eq!(
        catalog.resolve("one", "firmware").unwrap(),
        &target("w/one", "firmware-one", "bin", "firmware-one")
    );
    assert_eq!(catalog.resolve("one", "probe").unwrap().name, "probe");
    assert!(catalog.resolve("one", "example:two-probe").is_err());
    assert!(catalog.resolve("missing", "firmware").is_err());

    let mut stale = one();
    stale["metadata"]["board"]["aliases"]["wifi"] = json!("example:two-probe");
    assert!(parse(ws(vec![stale, two()])).is_err());

    let mut restricted = ws(vec![one(), two()]);
    restricted["workspace_default_members"] = json!(["w/one"]);
    assert_eq!(names(&parse(restricted).unwrap()), ["one", "two"]);

    let plain = ws(vec![
        one(),
        json!({"id": "w/plain", "name": "plain", "metadata": {}, "targets": []}),
    ]);
    assert_eq!(names(&parse(plain).unwrap()), ["one"]);

    let mut filtered = ws(vec![one(), two()]);
    filtered["workspace_members"] = json!(["w/one"]);
    assert_eq!(names(&parse(filtered).unwrap()), ["one"]);

    let mut nonmember = ws(vec![one(), two()]);
    nonmember["workspace_members"] = json!(["w/one"]);
    nonmember["packages"][1]["metadata"]["board"]["name"] = json!("bad name");
    assert_eq!(names(&parse(nonmember).unwrap()), ["one"]);
}

#[test]
fn supports_explicit_defaults_no_default_and_visible_subset() {
    let explicit = pkg(
        "w/explicit",
        "firmware-explicit",
        json!({
            "name": "explicit",
            "default": "example:special",
            "aliases": {"main": "bin:fw-explicit"},
        }),
        vec![exe("fw-explicit", "bin"), exe("special", "example")],
    );
    let catalog = parse(ws(vec![explicit])).unwrap();
    assert_eq!(
        catalog.resolve("explicit", "firmware").unwrap(),
        &target("w/explicit", "firmware-explicit", "example", "special")
    );
    assert_eq!(catalog.resolve("explicit", "main").unwrap().kind, "bin");

    let none = pkg(
        "w/none",
        "firmware-none",
        json!({"name": "none", "aliases": {"probe": "example:none-probe"}}),
        vec![exe("firmware-none", "bin"), exe("none-probe", "example")],
    );
    let catalog = parse(ws(vec![none])).unwrap();
    assert_eq!(catalog.resolve("none", "probe").unwrap().name, "none-probe");
    assert!(catalog.resolve("none", "firmware").is_err());

    let bad = pkg(
        "w/bad",
        "firmware-bad",
        json!({"name": "bad", "default": "example:missing"}),
        vec![exe("firmware-bad", "bin")],
    );
    let bad_subset = pkg(
        "w/bad2",
        "firmware-bad2",
        json!({"name": "bad2", "targets": ["example:missing"]}),
        vec![exe("firmware-bad2", "bin")],
    );
    assert!(parse(ws(vec![bad])).is_err());
    assert!(parse(ws(vec![bad_subset])).is_err());

    let subset = pkg(
        "w/subset",
        "firmware-subset",
        json!({
            "name": "subset",
            "default": "example:subset-probe",
            "aliases": {"probe": "example:subset-probe"},
            "targets": ["example:subset-probe", "example:subset-extra"],
        }),
        vec![
            exe("firmware-subset", "bin"),
            exe("subset-probe", "example"),
            exe("subset-extra", "example"),
            exe("subset-hidden", "example"),
        ],
    );
    let catalog = parse(ws(vec![subset.clone()])).unwrap();
    assert_eq!(
        catalog.resolve("subset", "probe").unwrap().name,
        "subset-probe"
    );
    assert_eq!(
        catalog.resolve("subset", "firmware").unwrap().name,
        "subset-probe"
    );
    assert!(catalog.resolve("subset", "example:subset-hidden").is_err());
    assert!(catalog.resolve("subset", "bin:firmware-subset").is_err());

    let mut narrowed = subset.clone();
    narrowed["metadata"]["board"]["targets"] = json!(["example:subset-extra"]);
    assert!(parse(ws(vec![narrowed])).is_err());
    let mut empty = subset;
    empty["metadata"]["board"]["targets"] = json!([]);
    assert!(parse(ws(vec![empty])).is_err());
}

#[test]
fn supports_multiple_declarations_and_merged_packages() {
    let dual = pkg(
        "w/dual",
        "firmware-dual",
        json!([
            {
                "name": "dual-a",
                "default": "example:dual-a",
                "aliases": {"probe": "example:dual-a"},
                "targets": ["example:dual-a", "example:dual-shared"],
            },
            {
                "name": "dual-b",
                "default": "example:dual-b",
                "aliases": {"probe": "example:dual-b"},
                "targets": ["example:dual-b", "example:dual-shared"],
            },
        ]),
        vec![
            exe("firmware-dual", "bin"),
            exe("dual-a", "example"),
            exe("dual-b", "example"),
            exe("dual-shared", "example"),
        ],
    );
    let catalog = parse(ws(vec![dual])).unwrap();
    assert_eq!(names(&catalog), ["dual-a", "dual-b"]);
    assert_eq!(catalog.resolve("dual-a", "probe").unwrap().name, "dual-a");
    assert_eq!(
        catalog.resolve("dual-b", "probe").unwrap().package,
        "firmware-dual"
    );
    assert_eq!(
        catalog
            .resolve("dual-a", "example:dual-shared")
            .unwrap()
            .package,
        "firmware-dual"
    );
    assert_eq!(
        catalog
            .resolve("dual-b", "example:dual-shared")
            .unwrap()
            .name,
        "dual-shared"
    );
    assert!(catalog.resolve("dual-a", "example:dual-b").is_err());

    let ma = pkg(
        "w/ma",
        "firmware-ma",
        json!({
            "name": "merged",
            "default": "bin:firmware-ma",
            "aliases": {"alpha": "example:ma-probe"},
        }),
        vec![exe("firmware-ma", "bin"), exe("ma-probe", "example")],
    );
    let mb = pkg(
        "w/mb",
        "firmware-mb",
        json!({
            "name": "merged",
            "aliases": {"beta": "example:mb-probe"},
        }),
        vec![exe("firmware-mb", "bin"), exe("mb-probe", "example")],
    );
    let catalog = parse(ws(vec![ma.clone(), mb.clone()])).unwrap();
    assert_eq!(
        catalog.resolve("merged", "alpha").unwrap(),
        &target("w/ma", "firmware-ma", "example", "ma-probe")
    );
    assert_eq!(
        catalog.resolve("merged", "beta").unwrap().package,
        "firmware-mb"
    );
    assert_eq!(
        catalog.resolve("merged", "firmware").unwrap().selector(),
        "bin:firmware-ma"
    );

    let mut conflict_a = ma;
    let mut conflict_b = mb;
    conflict_a["metadata"]["board"]["description"] = json!("A");
    conflict_b["metadata"]["board"]["description"] = json!("B");
    assert!(parse(ws(vec![conflict_a, conflict_b])).is_err());
}

#[test]
fn rejects_duplicate_defaults_aliases_packages_and_targets() {
    let da1 = pkg(
        "w/da",
        "firmware-da",
        json!({"name": "dupd", "default": "bin:firmware-da"}),
        vec![exe("firmware-da", "bin")],
    );
    let da2 = pkg(
        "w/db",
        "firmware-db",
        json!({"name": "dupd", "default": "bin:firmware-db"}),
        vec![exe("firmware-db", "bin")],
    );
    let mut daf = pkg(
        "w/df",
        "firmware-df",
        json!({"name": "dupd"}),
        vec![exe("firmware-df", "bin")],
    );
    daf["default_run"] = json!("firmware-df");
    assert!(parse(ws(vec![da1.clone(), da2])).is_err());
    assert!(parse(ws(vec![da1, daf])).is_err());

    let aa = pkg(
        "w/aa",
        "firmware-aa",
        json!({"name": "dupa", "aliases": {"probe": "example:aa"}}),
        vec![exe("aa", "example")],
    );
    let ab = pkg(
        "w/ab",
        "firmware-ab",
        json!({"name": "dupa", "aliases": {"probe": "example:ab"}}),
        vec![exe("ab", "example")],
    );
    assert!(parse(ws(vec![aa.clone(), ab])).is_err());
    for reserved in ["firmware", "bin:x"] {
        let mut aliases = aa["metadata"]["board"]["aliases"].clone();
        aliases[reserved] = json!("example:aa");
        let mut bad = aa.clone();
        bad["metadata"]["board"]["aliases"] = aliases;
        assert!(parse(ws(vec![bad])).is_err());
    }
    let mut reserved_valid = aa.clone();
    reserved_valid["metadata"]["board"]["aliases"] = json!({"firmware": "example:aa"});
    assert!(parse(ws(vec![reserved_valid])).is_err());

    let rep = pkg(
        "w/rep",
        "firmware-rep",
        json!([{"name": "rep"}, {"name": "rep"}]),
        vec![exe("firmware-rep", "bin")],
    );
    assert!(parse(ws(vec![rep])).is_err());

    let ca = pkg(
        "w/ca",
        "firmware-ca",
        json!({"name": "ca"}),
        vec![exe("firmware-ca", "bin"), exe("clash", "example")],
    );
    let cb = pkg(
        "w/cb",
        "firmware-cb",
        json!({"name": "cb"}),
        vec![exe("firmware-cb", "bin"), exe("clash", "example")],
    );
    assert!(parse(ws(vec![ca, cb])).is_err());
}

#[test]
fn accepts_real_cargo_metadata_null_and_lists_boards() {
    let mut one = one();
    one["manifest_path"] = json!("/tmp/Cargo.toml");
    one["targets"][0]["src_path"] = json!("/tmp/src/main.rs");
    one["targets"][0]["doc"] = json!(true);
    let mut null_metadata = two();
    null_metadata["metadata"] = Value::Null;
    let mut missing_metadata = two();
    missing_metadata.as_object_mut().unwrap().remove("metadata");
    let mut null_board = two();
    null_board["metadata"]["board"] = Value::Null;
    let mut ignored_target = pkg(
        "w/tool",
        "tool",
        json!({"name": "tool"}),
        vec![json!({
            "name": "build-script-build",
            "kind": ["custom-build"],
            "crate_types": ["bin"],
        })],
    );
    ignored_target["metadata"] = Value::Null;
    let catalog = parse(ws(vec![
        one,
        null_metadata,
        missing_metadata,
        null_board,
        ignored_target,
    ]))
    .unwrap();
    assert_eq!(names(&catalog), ["one"]);
    assert_eq!(catalog.root, PathBuf::from("/tmp/espp4-workspace"));
    let text = catalog.list();
    for expected in [
        "one",
        "firmware-one",
        "bin:firmware-one",
        "example:one-probe",
        "wifi=example:one-probe",
        "default: bin:firmware-one",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }

    assert!(Catalog::parse(b"not json").is_err());
    assert!(parse(ws(vec![])).is_ok());
    let empty = pkg(
        "w/empty",
        "firmware-empty",
        json!([]),
        vec![exe("firmware-empty", "bin")],
    );
    assert!(parse(ws(vec![empty])).is_err());
    let invalid = pkg(
        "w/invalid",
        "firmware-invalid",
        json!({"name": "bad name"}),
        vec![exe("firmware-invalid", "bin")],
    );
    assert!(parse(ws(vec![invalid])).is_err());
}

#[test]
fn hardware_defaults_validates_and_merges() {
    let hw_default = parse(ws(vec![one()])).unwrap().hardware("one").unwrap();
    assert_eq!(
        hw_default,
        Hardware {
            flash_mib: 16,
            console: Console::Uart
        }
    );
    assert!(parse(ws(vec![one()])).unwrap().hardware("missing").is_err());

    let explicit = pkg(
        "w/hw",
        "firmware-hw",
        json!({"name": "hw", "flash_mib": 32, "console": "usb-serial-jtag"}),
        vec![exe("firmware-hw", "bin")],
    );
    let hw = Hardware {
        flash_mib: 32,
        console: Console::UsbSerialJtag,
    };
    assert_eq!(
        parse(ws(vec![explicit])).unwrap().hardware("hw").unwrap(),
        hw
    );

    let single = |field: &str, value: Value, ok: bool| {
        let mut meta = json!({"name": "t"});
        meta[field] = value.clone();
        let board = pkg("w/t", "firmware-t", meta, vec![exe("firmware-t", "bin")]);
        assert_eq!(parse(ws(vec![board])).is_ok(), ok, "{field}={value}");
    };
    for (value, ok) in [
        (json!(16), true),
        (json!(32), true),
        (json!(8), false),
        (json!(64), false),
        (json!("32"), false),
        (json!(16.0), false),
    ] {
        single("flash_mib", value, ok);
    }
    for (value, ok) in [
        (json!("uart"), true),
        (json!("usb-serial-jtag"), true),
        (json!("usb"), false),
        (json!(1), false),
    ] {
        single("console", value, ok);
    }

    let flash = pkg(
        "w/a",
        "firmware-a",
        json!({"name": "hw", "flash_mib": 32}),
        vec![exe("firmware-a", "bin")],
    );
    let console = pkg(
        "w/b",
        "firmware-b",
        json!({"name": "hw", "console": "usb-serial-jtag"}),
        vec![exe("firmware-b", "bin")],
    );
    assert_eq!(
        parse(ws(vec![flash.clone(), console.clone()]))
            .unwrap()
            .hardware("hw")
            .unwrap(),
        hw
    );
    let mut bad_flash = console.clone();
    bad_flash["metadata"]["board"]["flash_mib"] = json!(16);
    assert!(parse(ws(vec![flash.clone(), bad_flash])).is_err());
    let mut bad_console = flash;
    bad_console["metadata"]["board"]["console"] = json!("uart");
    assert!(parse(ws(vec![bad_console, console])).is_err());
}

#[test]
fn attaches_tests_per_board_without_cross_board_leakage() {
    let package = pkg(
        "w/tst",
        "firmware-tst",
        json!([
            {
                "name": "lines",
                "aliases": {"probe": "example:tst-probe"},
                "tests": {
                    "example:tst-probe": {
                        "pass": ["  math: done  ", "booted"],
                        "timeout_ms": 6000,
                    },
                },
            },
            {
                "name": "heartbeat",
                "aliases": {"probe": "example:tst-probe"},
                "tests": {
                    "example:tst-probe": {"irqs_per_second": 43},
                },
            },
            {
                "name": "plain",
                "aliases": {"probe": "example:tst-probe"},
            },
            {
                "name": "bin-test",
                "tests": {
                    "bin:firmware-tst": {"irqs_per_second": 7},
                },
            },
        ]),
        vec![exe("firmware-tst", "bin"), exe("tst-probe", "example")],
    );
    let catalog = parse(ws(vec![package])).unwrap();
    assert_eq!(
        catalog.resolve("lines", "probe").unwrap().test,
        Some(Test::Lines {
            pass: vec!["math: done".into(), "booted".into()],
            timeout_ms: std::num::NonZeroU32::new(6000).unwrap(),
        })
    );
    assert_eq!(
        catalog.resolve("heartbeat", "probe").unwrap().test,
        Some(Test::Heartbeat {
            irqs_per_second: std::num::NonZeroU32::new(43).unwrap(),
        })
    );
    assert_eq!(catalog.resolve("plain", "probe").unwrap().test, None);
    assert_eq!(
        catalog
            .resolve("bin-test", "bin:firmware-tst")
            .unwrap()
            .test,
        Some(Test::Heartbeat {
            irqs_per_second: std::num::NonZeroU32::new(7).unwrap(),
        })
    );
}

#[test]
fn rejects_invalid_test_declarations() {
    let board_with = |tests: Value| {
        pkg(
            "w/bad",
            "firmware-bad",
            json!({
                "name": "bad",
                "aliases": {"probe": "example:bad-probe"},
                "tests": tests,
            }),
            vec![exe("firmware-bad", "bin"), exe("bad-probe", "example")],
        )
    };
    let rejects = |tests: Value| {
        let package = board_with(tests);
        assert!(parse(ws(vec![package])).is_err());
    };

    for key in ["probe", "example:missing", "wifi", "bin:missing"] {
        rejects(json!({key: {"irqs_per_second": 1}}));
    }
    for test in [
        json!({"pass": [], "timeout_ms": 100}),
        json!({"pass": [""], "timeout_ms": 100}),
        json!({"pass": ["   "], "timeout_ms": 100}),
        json!({"pass": ["a\nb"], "timeout_ms": 100}),
        json!({"pass": ["a\rb"], "timeout_ms": 100}),
        json!({"pass": ["a", " a "], "timeout_ms": 100}),
        json!({"pass": ["a"], "timeout_ms": 0}),
        json!({"pass": ["a"]}),
        json!({"pass": ["a"], "timeout_ms": 100, "extra": true}),
        json!({"pass": "a", "timeout_ms": 100}),
        json!({"timeout_ms": 100}),
        json!({"irqs_per_second": 0}),
        json!({"irqs_per_second": 1, "extra": true}),
        json!({}),
        json!({"irqs_per_second": "1"}),
    ] {
        rejects(json!({"example:bad-probe": test}));
    }

    let mut hidden = board_with(json!({"example:hidden": {"irqs_per_second": 1}}));
    hidden["metadata"]["board"]["targets"] = json!(["example:bad-probe"]);
    hidden["targets"]
        .as_array_mut()
        .unwrap()
        .push(exe("hidden", "example"));
    assert!(parse(ws(vec![hidden])).is_err());
}
