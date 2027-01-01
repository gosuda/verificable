use crate::fault::select::{Added, matches_source, patch};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::Path,
    time::Duration,
};
use tempfile::NamedTempFile;
use verificable::Error;

pub(super) const HELP: &str = "\
cargo verificable check [--workspace] [--in-diff PATCH] [--limit N]
    [--timeout SECONDS] [--cases N] [--seed N] [--json] [--incremental | --fresh]

Run at the root of a trusted Cargo workspace. Builds and tests can have
external effects. Cargo tests run first, then proofs, properties, registered
simulations, fault injection and mutation. The last two run tests repeatedly
in disposable copies. Install cargo-mutants 27.1.0 for mutation.

By default check all members. A Git patch selects added lines for source
checks and both campaigns. Cargo tests and scenarios still cover all members.
--limit caps fault sites, fault attempts and mutations separately.
--timeout sets one shared wall-clock budget (default 2700, max 86400).
--cases and --seed override generated inputs and registered scenario settings.
--fresh ignores saved results. A proof never covers the whole workspace.

Exit precedence: 7 confirmed failure or missed edit, 124 timeout, 3 tool
error, 2 invalid input, 1 open proof, 8 incomplete or skipped, 6 tested.
Check reports all five methods independently, even after a failed proof.";

pub(super) struct Options {
    pub timeout: Duration,
    pub cases: Option<usize>,
    pub seed: Option<u64>,
    pub limit: Option<usize>,
    pub json: bool,
    diff: Option<Diff>,
}

struct Diff {
    snapshot: NamedTempFile,
    changes: BTreeMap<String, Added>,
}

impl Diff {
    fn read(path: &Path) -> Result<Self, &'static str> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let invalid = "--in-diff needs a regular UTF-8 Git patch of at most 16 MiB";
        if !path.is_file() {
            return Err(invalid);
        }
        let mut text = String::new();
        let input = fs::File::open(path).map_err(|_| invalid)?;
        if !input.metadata().is_ok_and(|m| m.is_file()) {
            return Err(invalid);
        }
        input
            .take(LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|_| invalid)?;
        if text.len() as u64 > LIMIT {
            return Err(invalid);
        }
        let changes = patch(&text).ok_or(invalid)?;
        // All methods must see the same bytes, even if a baseline test
        // rewrites the original diff. Git paths are filters, never inputs.
        let temporary = "cannot save the private diff snapshot";
        let mut snapshot = NamedTempFile::new().map_err(|_| temporary)?;
        snapshot.write_all(text.as_bytes()).map_err(|_| temporary)?;
        Ok(Self { snapshot, changes })
    }
}

impl Options {
    pub fn parse(args: Vec<OsString>) -> Result<Self, &'static str> {
        let mut opts = Self {
            timeout: Duration::from_secs(2700),
            cases: None,
            seed: None,
            limit: None,
            json: false,
            diff: None,
        };
        let mut seen = BTreeSet::new();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let flag = arg.to_str().ok_or("expected a check option")?;
            if !seen.insert(arg.clone()) {
                return Err("repeated check option");
            }
            let mut next = || {
                args.next()
                    .filter(|s| !s.is_empty() && !s.to_string_lossy().starts_with('-'))
                    .ok_or("missing value for check option")
            };
            let mut number = || {
                next()?
                    .to_str()
                    .and_then(|v| v.parse::<u64>().ok())
                    .ok_or("expected an unsigned integer")
            };
            match flag {
                "--workspace" => {}
                "--json" => opts.json = true,
                "--in-diff" => opts.diff = Some(Diff::read(Path::new(&next()?))?),
                "--timeout" => {
                    let seconds = number()?;
                    if !(1..=86400).contains(&seconds) {
                        return Err("--timeout expects 1 to 86400 seconds");
                    }
                    opts.timeout = Duration::from_secs(seconds);
                }
                "--cases" => {
                    let count = number()?;
                    if !(1..=10_000_000).contains(&count) {
                        return Err("--cases expects 1 to 10000000 inputs");
                    }
                    opts.cases = Some(count as usize);
                }
                "--seed" => opts.seed = Some(number()?),
                "--limit" => {
                    opts.limit = Some(
                        usize::try_from(number()?)
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or("--limit expects a positive integer")?,
                    )
                }
                _ => return Err("unknown check option"),
            }
        }
        Ok(opts)
    }

    pub fn scope(&self) -> &'static str {
        if self.diff.is_some() {
            "diff"
        } else {
            "workspace"
        }
    }

    pub fn changed_sources(&self) -> BTreeSet<&str> {
        self.diff
            .iter()
            .flat_map(|d| d.changes.keys())
            .map(String::as_str)
            .filter(|p| p.ends_with(".rs") && p.split('/').any(|part| part == "src"))
            .collect()
    }

    pub fn select(
        &self,
        path: &Path,
        text: &str,
        pending: &mut BTreeSet<&str>,
    ) -> Result<Option<BTreeSet<usize>>, Error> {
        let Some(diff) = &self.diff else {
            return Ok(None);
        };
        let path = path
            .to_str()
            .ok_or_else(|| Error::Input("expected a UTF-8 source path".into()))?;
        let path = path.replace(std::path::MAIN_SEPARATOR, "/");
        let Some(lines) = diff.changes.get(&path) else {
            return Ok(Some(BTreeSet::new()));
        };
        if !matches_source(lines, text) {
            return Err(Error::Input(
                "patch does not match the current source".into(),
            ));
        }
        pending.remove(path.as_str());
        Ok(Some(lines.keys().copied().collect()))
    }

    pub fn campaign(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "--json".into(),
            "--workspace".into(),
            "--timeout".into(),
            self.timeout.as_secs().to_string().into(),
        ];
        if let Some(n) = self.limit {
            args.extend(["--limit".into(), n.to_string().into()]);
        }
        if let Some(diff) = &self.diff {
            args.extend([
                "--in-diff".into(),
                diff.snapshot.path().as_os_str().to_owned(),
            ]);
        }
        args
    }
}
