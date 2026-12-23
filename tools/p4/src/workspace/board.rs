use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::PathBuf,
};

use miette::{IntoDiagnostic, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;

#[cfg(test)]
#[path = "board_tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub package: String,
    pub package_id: String,
    pub kind: String,
    pub name: String,
    pub(crate) test: Option<Test>,
}

impl Target {
    fn selector(&self) -> String {
        format!("{}:{}", self.kind, self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Test {
    Lines {
        pass: Vec<String>,
        timeout_ms: std::num::NonZeroU32,
    },
    Heartbeat {
        irqs_per_second: std::num::NonZeroU32,
    },
}

impl Test {
    fn normalize(&mut self) -> Result<()> {
        let Test::Lines { pass, .. } = self else {
            return Ok(());
        };
        ensure!(!pass.is_empty(), "pass must contain at least one line");
        let mut seen = BTreeSet::new();
        for line in pass {
            ensure!(
                !line.contains(['\n', '\r']),
                "pass entries must be single-line"
            );
            *line = line.trim().to_owned();
            ensure!(!line.is_empty(), "pass entries must not be empty");
            ensure!(seen.insert(line.as_str()), "duplicate pass entry: {line}");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Console {
    #[default]
    Uart,
    UsbSerialJtag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hardware {
    pub flash_mib: u8,
    pub console: Console,
}

impl Default for Hardware {
    fn default() -> Self {
        Self {
            flash_mib: 16,
            console: Console::Uart,
        }
    }
}

#[derive(Debug)]
pub struct Catalog {
    pub root: PathBuf,
    boards: BTreeMap<String, Board>,
}

#[derive(Debug, Default)]
struct Board {
    description: String,
    packages: BTreeSet<String>,
    aliases: BTreeMap<String, String>,
    default: Option<String>,
    targets: BTreeMap<String, Target>,
    flash_mib: Option<u8>,
    console: Option<Console>,
}

#[derive(Deserialize)]
struct CargoMetadata {
    workspace_root: PathBuf,
    workspace_members: Vec<String>,
    packages: Vec<CargoPackage>,
}

#[derive(Deserialize)]
struct CargoPackage {
    id: String,
    name: String,
    metadata: Option<Value>,
    #[serde(default)]
    targets: Vec<CargoTarget>,
    default_run: Option<String>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
    #[serde(default)]
    kind: Vec<String>,
    #[serde(default)]
    crate_types: Vec<String>,
}

#[derive(Deserialize)]
struct Declaration {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    aliases: BTreeMap<String, String>,
    default: Option<String>,
    targets: Option<Vec<String>>,
    flash_mib: Option<u8>,
    console: Option<Console>,
    #[serde(default)]
    tests: BTreeMap<String, Test>,
}

pub(crate) fn valid_board_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn join_keys<'a>(keys: impl Iterator<Item = &'a String>) -> String {
    keys.map(String::as_str).collect::<Vec<_>>().join(", ")
}

fn parse_declarations(board: Value, package: &str) -> Result<Vec<Declaration>> {
    let parse = |value: Value| -> Result<Declaration> {
        serde_json::from_value(value)
            .map_err(|error| miette::miette!("{package}: invalid board declaration: {error}"))
    };
    match board {
        Value::Object(fields) => Ok(vec![parse(Value::Object(fields))?]),
        Value::Array(items) if !items.is_empty() => items.into_iter().map(parse).collect(),
        _ => Err(miette::miette!("{package}: missing board declaration")),
    }
}

impl Board {
    fn add(
        &mut self,
        package: &CargoPackage,
        mut decl: Declaration,
        exes: &[Target],
    ) -> Result<()> {
        let context = format!("{}/{}", package.name, decl.name);
        let available: Vec<String> = exes.iter().map(Target::selector).collect();
        let visible = decl.targets.as_deref().unwrap_or(available.as_slice());
        if visible.is_empty() || visible.iter().any(|selector| !available.contains(selector)) {
            let expected = available.join(", ");
            bail!("{context}: expected executable targets from {expected}");
        }
        let run = package.default_run.as_ref().map(|run| format!("bin:{run}"));
        let main = decl.default.or(run);
        for selector in main.iter().chain(decl.aliases.values()) {
            if !visible.contains(selector) {
                bail!("{context}: no visible target ({selector})");
            }
        }
        for key in decl.aliases.keys() {
            if key == "firmware" || key.contains(':') || self.aliases.contains_key(key) {
                bail!("{}: duplicate or reserved alias: {key}", decl.name);
            }
        }
        if main.is_some() && self.default.is_some() {
            bail!("{}: multiple default applications", decl.name);
        }
        let d = decl.description.as_str();
        if !d.is_empty() && !self.description.is_empty() && self.description != d {
            bail!("{}: conflicting descriptions", decl.name);
        }
        if let Some(flash_mib) = decl.flash_mib {
            if !matches!(flash_mib, 16 | 32) {
                bail!("{context}: flash_mib must be 16 or 32 (got {flash_mib})");
            }
            if self.flash_mib.is_some_and(|current| current != flash_mib) {
                bail!("{}: conflicting flash_mib", decl.name);
            }
        }
        if let Some(console) = decl.console
            && self.console.is_some_and(|current| current != console)
        {
            bail!("{}: conflicting console", decl.name);
        }
        for (selector, test) in &mut decl.tests {
            ensure!(
                visible.contains(selector),
                "{context}: test selector must be a visible target selector (not an alias): {selector}"
            );
            test.normalize()
                .map_err(|error| miette::miette!("{context}: {selector}: {error}"))?;
        }
        if !self.packages.insert(package.name.clone()) {
            bail!("{}: declared twice in one package", decl.name);
        }
        if let Some(main) = main {
            self.default = Some(main);
        }
        if self.description.is_empty() {
            self.description = d.to_owned();
        }
        if let Some(flash_mib) = decl.flash_mib {
            self.flash_mib = Some(flash_mib);
        }
        if let Some(console) = decl.console {
            self.console = Some(console);
        }
        self.aliases.extend(decl.aliases);
        for (target, selector) in exes.iter().zip(&available) {
            if visible.contains(selector) {
                let mut target = target.clone();
                target.test = decl.tests.remove(selector);
                self.targets.insert(selector.clone(), target);
            }
        }
        Ok(())
    }
}

impl Catalog {
    pub fn parse(json: &[u8]) -> Result<Self> {
        let metadata: CargoMetadata = serde_json::from_slice(json).into_diagnostic()?;
        let members: HashSet<String> = metadata.workspace_members.into_iter().collect();
        let mut boards = BTreeMap::<String, Board>::new();
        let mut outputs = HashSet::new();
        let mut conflicts = Vec::new();
        for mut package in metadata.packages {
            if !members.contains(&package.id) {
                continue;
            }
            let Some(metadata) = package.metadata.as_mut().and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(board) = metadata.remove("board").filter(|board| !board.is_null()) else {
                continue;
            };
            let exes: Vec<Target> = package
                .targets
                .iter()
                .filter_map(|target| {
                    let kind = target.kind.first()?;
                    if !matches!(kind.as_str(), "bin" | "example")
                        || !target.crate_types.iter().any(|kind| kind == "bin")
                    {
                        return None;
                    }
                    Some(Target {
                        package: package.name.clone(),
                        package_id: package.id.clone(),
                        kind: kind.clone(),
                        name: target.name.clone(),
                        test: None,
                    })
                })
                .collect();
            for decl in parse_declarations(board, &package.name)? {
                if !valid_board_name(&decl.name) {
                    bail!("{}: invalid board name: {}", package.name, decl.name);
                }
                let board = boards.entry(decl.name.clone()).or_default();
                board.add(&package, decl, &exes)?;
            }
            for target in &exes {
                let selector = target.selector();
                if !outputs.insert(selector.clone()) && !conflicts.contains(&selector) {
                    conflicts.push(selector);
                }
            }
        }
        if !conflicts.is_empty() {
            bail!("duplicate firmware targets: {}", conflicts.join(", "));
        }
        Ok(Self {
            root: metadata.workspace_root,
            boards,
        })
    }

    pub fn require_board(&self, name: &str) -> Result<()> {
        ensure!(
            self.boards.contains_key(name),
            "unknown board: {name}; available: {}",
            join_keys(self.boards.keys())
        );
        Ok(())
    }

    pub(crate) fn hardware(&self, name: &str) -> Result<Hardware> {
        self.require_board(name)?;
        let board = &self.boards[name];
        Ok(Hardware {
            flash_mib: board.flash_mib.unwrap_or(16),
            console: board.console.unwrap_or_default(),
        })
    }

    pub fn resolve(&self, board: &str, selector: &str) -> Result<&Target> {
        self.require_board(board)?;
        let found = &self.boards[board];
        let requested = if selector == "firmware" {
            found.default.clone().ok_or_else(|| {
                miette::miette!("{board}: specify an application; no default configured")
            })?
        } else if selector.contains(':') {
            selector.to_owned()
        } else {
            found
                .aliases
                .get(selector)
                .cloned()
                .unwrap_or_else(|| format!("example:{selector}"))
        };
        if let Some(target) = found.targets.get(&requested) {
            return Ok(target);
        }
        if let Some(local) = requested.strip_prefix("example:") {
            let full = format!("example:{board}-{local}");
            if let Some(target) = found.targets.get(&full) {
                return Ok(target);
            }
        }
        let targets = join_keys(found.targets.keys());
        bail!("{board}: unknown application: {selector}; targets: {targets}");
    }

    pub fn list(&self) -> String {
        self.boards
            .iter()
            .map(|(name, board)| {
                let packages = join_keys(board.packages.iter());
                let targets = join_keys(board.targets.keys());
                let aliases = board
                    .aliases
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let aliases = if aliases.is_empty() { "none" } else { aliases.as_str() };
                let default = board.default.as_deref().unwrap_or("none");
                format!(
                    "{name}: {}\n  packages: {packages}\n  default: {default}\n  targets: {targets}\n  aliases: {aliases}\n",
                    board.description
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
