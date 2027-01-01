//! Select production code separately from the Cargo tests that exercise it.
use serde::Serialize;
use std::{
    ffi::OsString,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

pub(super) const HELP: &str = "\
cargo verificable mutate [--json] [--list | --suggest] [--package NAME | --workspace]
    [--file GLOB] [--in-diff FILE] [--lib | --test NAME] [--limit N]
    [--timeout SECONDS] [--pbt] [--lean] [--compare BEFORE.json] [--id ID]
    [--incremental | --fresh]

Run from the root of a trusted Cargo project. Requires cargo-mutants 27.1.0.
--list discovers mutations without running tests. Only implementations change.
--file and --in-diff restrict the code to change. --lib and --test restrict tests.
--id selects one reported mutation. --limit selects at most N (default all).
--timeout bounds each command in seconds (default 120). Cargo runs offline.
Tests and build scripts can run arbitrary code. Copies are not security sandboxes.

The original and each runnable mutation must give repeatable Cargo outcomes.
--incremental reuses repeatable catches for unchanged locked projects.
--fresh reruns and refreshes them. Discovery always runs. Reused results omit
test names. --compare, --pbt and --lean always run their checks again.
--pbt and --lean report separate evidence for supported standalone functions.
Both use the package edition. Lean rechecks support Rust 2021 and 2024.
--suggest looks for one regression per missed edit. It never writes the project.
Use one package and library tests (no --test). Start with --lib --limit 5.
Use a single-expression function at the library root with 1 to 4 bool or
fixed-width integer inputs and a scalar result (up to 64 bits). Supply
hax_lib::ensures or a direct unit-test comparison to a named input.
PBT samples one rule with seed 0 and honors hax_lib::requires. Each sample
and each Cargo command gets --timeout. Only the new test runs in each replay.
Confirmed means two original passes and two matching assertion failures
on that edit. Review the rule before copying it. The score stays unchanged.
Unavailable means no supported witness. Incomplete means a check did not
finish reliably. See each suggestion for the reason. No test is installed.
--compare matches IDs from an earlier mutate --json run with the same test scope.
When adding tests alone, select the original implementation with --file.
Exit 0 means listed or all selected mutations caught, 7 missed, 8 incomplete,
2 invalid request, 3 tool error, 124 timeout. A score is not a proof.";

#[derive(Debug, Default, Serialize)]
pub(super) struct Scope {
    pub package: Option<String>,
    pub workspace: bool,
    lib: bool,
    pub test: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct Options {
    pub scope: Scope,
    pub list: bool,
    pub suggest: bool,
    pub pbt: bool,
    pub lean: bool,
    pub compare: Option<PathBuf>,
    pub limit: Option<usize>,
    pub timeout: Duration,
    // Keep the absolute deadline out of the incremental key.
    #[serde(skip)]
    pub deadline: Option<Instant>,
    pub id: Option<String>,
    pub file: Option<String>,
    // The result key binds the patch bytes. A runner's temporary file name
    // may change between CI jobs without changing the selection.
    #[serde(skip)]
    pub diff: Option<PathBuf>,
}

impl Options {
    pub fn remaining(&self) -> Duration {
        self.deadline.map_or(self.timeout, |deadline| {
            self.timeout
                .min(deadline.saturating_duration_since(Instant::now()))
        })
    }

    pub fn parse(args: Vec<OsString>) -> Result<Self, String> {
        let mut opts = Self {
            scope: Scope::default(),
            list: false,
            suggest: false,
            pbt: false,
            lean: false,
            compare: None,
            limit: None,
            timeout: Duration::from_secs(120),
            deadline: None,
            id: None,
            file: None,
            diff: None,
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let flag = flag.to_str().ok_or("invalid option encoding")?;
            if !seen.insert(flag.to_owned()) {
                return Err(format!("duplicate option {flag}"));
            }
            let mut value = || {
                args.next()
                    .and_then(|s| s.into_string().ok())
                    .filter(|s| !s.trim().is_empty() && !s.starts_with('-'))
                    .ok_or_else(|| format!("missing value for {flag}"))
            };
            match flag {
                "--json" => {}
                "--list" => opts.list = true,
                "--suggest" => opts.suggest = true,
                "--pbt" => opts.pbt = true,
                "--lean" => opts.lean = true,
                "--file" => opts.file = Some(value()?),
                "--package" => opts.scope.package = Some(value()?),
                "--workspace" => opts.scope.workspace = true,
                "--lib" => opts.scope.lib = true,
                "--test" => opts.scope.test = Some(value()?),
                "--in-diff" => opts.diff = Some(value()?.into()),
                "--compare" => opts.compare = Some(value()?.into()),
                "--id" => opts.id = Some(value()?),
                "--limit" => {
                    opts.limit = Some(
                        value()?
                            .parse()
                            .ok()
                            .filter(|&n| n > 0)
                            .ok_or("--limit requires a positive integer")?,
                    )
                }
                "--timeout" => {
                    opts.timeout = Duration::from_secs(
                        value()?
                            .parse()
                            .ok()
                            .filter(|n| (1..=86_400).contains(n))
                            .ok_or("--timeout must be between 1 and 86400 seconds")?,
                    )
                }
                _ => return Err(format!("unknown mutate option {flag}")),
            }
        }
        if opts.scope.workspace && opts.scope.package.is_some() {
            return Err("choose either --workspace or --package".into());
        }
        if opts.scope.lib && opts.scope.test.is_some() {
            return Err("choose either --lib or --test".into());
        }
        if opts.list && opts.suggest {
            return Err("choose either --list or --suggest".into());
        }
        if opts.list && (opts.pbt || opts.lean || opts.compare.is_some()) {
            return Err("--list cannot run observers or compare results".into());
        }
        if let Some(path) = &mut opts.diff {
            *path = path
                .canonicalize()
                .map_err(|e| format!("cannot open --in-diff file: {e}"))?;
            if !path.is_file() {
                return Err("--in-diff requires a diff file".into());
            }
        }
        Ok(opts)
    }

    pub fn discovery(&self) -> Command {
        let mut cmd = Command::new("cargo-mutants");
        cmd.args(["mutants", "--list", "--json", "--no-config"]);
        self.scope.packages(&mut cmd);
        if let Some(file) = &self.file {
            cmd.args(["--file", file]);
        }
        if let Some(diff) = &self.diff {
            cmd.arg("--in-diff").arg(diff);
        }
        cmd
    }

    pub fn cargo_test(&self, locked: bool) -> Command {
        self.scope.cargo_test(locked)
    }
}

pub(crate) fn baseline(locked: bool) -> Command {
    let scope = Scope {
        workspace: true,
        ..Scope::default()
    };
    scope.test(locked, false)
}

impl Scope {
    fn packages(&self, command: &mut Command) {
        if self.workspace {
            command.arg("--workspace");
        }
        if let Some(p) = &self.package {
            command.args(["--package", p]);
        }
    }

    pub fn regression(package: &str, locked: bool, name: &str) -> Command {
        let library = Self {
            package: Some(package.to_owned()),
            lib: true,
            ..Self::default()
        };
        let mut cmd = library.cargo_test(locked);
        cmd.args(["--exact", name]);
        cmd
    }

    fn cargo_test(&self, locked: bool) -> Command {
        self.test(locked, true)
    }

    fn test(&self, locked: bool, offline: bool) -> Command {
        let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        cmd.arg("test");
        if offline {
            cmd.arg("--offline");
        }
        cmd.args([
            "--color",
            "never",
            "--message-format=json",
            "--no-fail-fast",
        ]);
        self.packages(&mut cmd);
        if locked {
            cmd.arg("--locked");
        }
        if self.lib {
            cmd.arg("--lib");
        }
        if let Some(name) = &self.test {
            cmd.args(["--test", name]);
        }
        cmd.args([
            "--",
            "--test-threads=1",
            "--color",
            "never",
            "--format",
            "pretty",
        ]);
        cmd
    }
}
