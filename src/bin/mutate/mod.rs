//! Use cargo-mutants for discovery, then test one edit at a time in fresh
//! Cargo projects so every observer sees the same changed implementation.
pub(super) mod cargo;
mod discover;
mod evidence;
mod incremental;
mod options;
mod report;
pub(super) mod sandbox;
mod suggest;

use cargo::{Outcome, Trial};
use discover::Mutation;
use evidence::{Evidence, Observer};
use options::Options;
use report::{BACKEND, Observation, Report};
use sandbox::{Sandbox, Work};
use std::{
    collections::BTreeMap, env, ffi::OsString, fs, path::Path, process::Command, time::Duration,
};

type Failure = (u8, String);
fn tool(reason: String) -> Failure {
    (3, reason)
}
fn input(reason: String) -> Failure {
    (2, reason)
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), Failure> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{}", options::HELP);
        return Ok(());
    }
    let json = args.iter().any(|s| s == "--json");
    let mut report = Report::default();
    let parsed = Options::parse(args);
    let result = match &parsed {
        Err(reason) => Err(input(format!("{reason}\n{}", options::HELP))),
        Ok(options) => execute(options, &mut report),
    };
    let (status, code) = match &result {
        Ok(verdict) => *verdict,
        Err((2, _)) => ("input_error", 2),
        Err((124, _)) => ("timeout", 124),
        Err(_) => ("tool_error", 3),
    };
    report.print(
        parsed.as_ref().ok(),
        json,
        status,
        code,
        result
            .as_ref()
            .err()
            .and_then(|(_, reason)| reason.lines().next()),
    );
    result?;
    if code == 0 {
        Ok(())
    } else {
        Err((code, format!("mutation test {status}")))
    }
}

fn backend(work: &Work, cmd: Command, timeout: Duration) -> Result<sandbox::Run, Failure> {
    let run = work.run(cmd, timeout).map_err(|e| tool(format!(
        "cannot run cargo-mutants. Install with cargo install cargo-mutants --version '=27.1.0' --locked. {e}"
    )))?;
    if run.timed_out {
        return Err((124, "cargo-mutants timed out".into()));
    }
    if run.truncated {
        return Err(tool(
            "cargo-mutants output exceeded the capture limit. Narrow --file or --package".into(),
        ));
    }
    if run.code != Some(0) {
        let message = String::from_utf8_lossy(&run.stderr);
        let hint = message
            .lines()
            .find(|line| !line.is_empty())
            .unwrap_or("check the package and diff");
        return Err(tool(format!("cargo-mutants discovery failed. {hint}")));
    }
    Ok(run)
}

fn listing(run: sandbox::Run, in_diff: bool) -> Vec<u8> {
    // cargo-mutants 27.1.0 exits before its JSON writer on these three
    // successful diff outcomes. Other missing or broken output is an error.
    if in_diff
        && run.stdout.is_empty()
        && matches!(
            String::from_utf8_lossy(&run.stderr).trim(),
            "INFO No mutants to filter"
                | "INFO Diff file is empty"
                | "INFO Diff changes no Rust source files"
        )
    {
        return b"[]".to_vec();
    }
    run.stdout
}

fn execute(opts: &Options, report: &mut Report) -> Result<(&'static str, u8), Failure> {
    let root = env::current_dir().map_err(|e| input(e.to_string()))?;
    if !root.join("Cargo.toml").is_file() {
        return Err(input(
            "run mutate at a Cargo project root with Cargo.toml".into(),
        ));
    }
    let sandbox = Sandbox::new(&root).map_err(input)?;
    let mut version = Command::new("cargo-mutants");
    version.args(["mutants", "--version"]);
    let output = backend(&sandbox.fresh().map_err(tool)?, version, opts.timeout)?;
    if String::from_utf8_lossy(&output.stdout).trim() != BACKEND {
        return Err(tool(format!(
            "mutate requires {BACKEND} to interpret source spans"
        )));
    }
    report.backend = Some(BACKEND.to_owned());
    let run = backend(
        &sandbox.fresh().map_err(tool)?,
        opts.discovery(),
        opts.timeout,
    )?;
    let raw = listing(run, opts.diff.is_some());
    let found = discover::discover(sandbox.pristine(), &raw).map_err(tool)?;
    drop(raw);
    let mut mutations = found.mutants;
    report.skipped = found.skipped;
    report.discovered = mutations.len() + report.skipped.len();
    mutations.sort_by(|a, b| {
        (&a.package, &a.file, a.line, a.column, &a.id)
            .cmp(&(&b.package, &b.file, b.line, b.column, &b.id))
    });
    if let Some(id) = &opts.id {
        mutations.retain(|m| &m.id == id);
        if mutations.len() != 1 {
            return Err(input(
                "--id must match one eligible mutation in this selection".into(),
            ));
        }
    }
    if let Some(limit) = opts.limit {
        mutations.truncate(limit);
    }
    report.select(opts, &mutations).map_err(input)?;
    if opts.list {
        return Ok(("listed", 0));
    }
    if mutations.is_empty() {
        return Ok(("empty", 8));
    }

    let mut campaign = incremental::Campaign::lookup(&sandbox, opts, &mutations);
    if !campaign.restore(report) {
        let original = trial(&sandbox, opts, None);
        let repeat = original.conclusive().then(|| trial(&sandbox, opts, None));
        let mut baseline = original.classify(repeat.as_ref(), None);
        campaign.check_baseline(&original, &mut baseline);
        let status = baseline.status;
        report.baseline = Some(baseline);
        match status {
            "passed" => {}
            "timeout" => return Ok(("timeout", 124)),
            "error" => return Ok(("tool_error", 3)),
            "unstable" => return Ok(("unstable_baseline", 8)),
            _ => return Ok(("baseline_failed", 8)),
        }
        let mut cache = OriginalEvidence::default();
        if opts.pbt || opts.lean {
            cache.editions = editions(&sandbox.fresh().map_err(tool)?, opts.timeout)?;
        }
        for (i, (m, row)) in mutations.iter().zip(&mut report.mutants).enumerate() {
            row.cargo = campaign.run(i, || test_mutant(&sandbox, opts, m, &original));
            if !matches!(row.cargo.status, "caught" | "missed") {
                continue;
            }
            if opts.pbt {
                row.pbt = Some(cache.observe(Observer::Pbt, &sandbox, m, opts.timeout));
            }
            if opts.lean {
                row.lean = Some(cache.observe(Observer::Lean, &sandbox, m, opts.timeout));
            }
        }
    }
    if opts.suggest {
        suggest::add(&sandbox, opts, &mutations, &mut report.mutants);
    }
    Ok(report.finish())
}

fn working_copy(sandbox: &Sandbox, edit: Option<&Mutation>) -> Result<Work, String> {
    let work = sandbox.fresh()?;
    if let Some(m) = edit {
        let path = work.root().join(&m.file);
        let source =
            fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", m.file))?;
        let changed = m.apply(&source)?;
        fs::write(&path, changed)
            .map_err(|e| format!("cannot change the copy of {}: {e}", m.file))?;
    }
    Ok(work)
}

fn trial(sandbox: &Sandbox, opts: &Options, edit: Option<&Mutation>) -> Trial {
    match working_copy(sandbox, edit) {
        Ok(work) => cargo::run(&work, opts),
        Err(e) => Trial::Error(e),
    }
}

fn test_mutant(sandbox: &Sandbox, opts: &Options, m: &Mutation, original: &Trial) -> Outcome {
    let first = trial(sandbox, opts, Some(m));
    let repeat = first.conclusive().then(|| trial(sandbox, opts, Some(m)));
    first.classify(repeat.as_ref(), Some(original))
}

#[derive(serde::Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    #[serde(default)]
    workspace_default_members: Vec<String>,
}

#[derive(serde::Deserialize)]
struct Package {
    name: String,
    id: Option<String>,
    edition: String,
    targets: Vec<Target>,
}

#[derive(serde::Deserialize)]
struct Target {
    kind: Vec<String>,
    edition: String,
    src_path: Option<std::path::PathBuf>,
    test: Option<bool>,
}

fn metadata(work: &Work, timeout: Duration) -> Result<Metadata, Failure> {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args([
        "metadata",
        "--offline",
        "--no-deps",
        "--format-version",
        "1",
    ]);
    if work.root().join("Cargo.lock").is_file() {
        cmd.arg("--locked");
    }
    let output = work.run(cmd, timeout).map_err(tool)?;
    if output.timed_out {
        return Err((124, "cargo metadata timed out".into()));
    }
    if output.code != Some(0) || output.truncated {
        return Err(tool(
            "could not determine package editions with cargo metadata".into(),
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| tool("invalid cargo metadata for mutation observers".into()))
}

// Cargo resolves workspace.package.edition, which can differ from the
// edition of either the CLI or the package at the workspace root.
fn editions(work: &Work, timeout: Duration) -> Result<BTreeMap<String, String>, Failure> {
    let meta = metadata(work, timeout)?;
    let mut editions = BTreeMap::new();
    for package in meta.packages {
        // A module can be shared by two targets. Do not interpret it in
        // the package edition when a library or binary overrides that choice.
        if package.targets.iter().any(|t| {
            !matches!(
                t.kind.first().map(String::as_str),
                Some("test" | "bench" | "example" | "custom-build")
            ) && t.edition != package.edition
        }) {
            continue;
        }
        if editions.insert(package.name, package.edition).is_some() {
            return Err(tool("ambiguous package in cargo metadata".into()));
        }
    }
    Ok(editions)
}

#[derive(Default)]
struct OriginalEvidence {
    editions: BTreeMap<String, String>,
    pbt: BTreeMap<(String, String, Option<String>), Evidence>,
    lean: BTreeMap<(String, String, Option<String>), Evidence>,
}

impl OriginalEvidence {
    fn observe(
        &mut self,
        observer: Observer,
        sandbox: &Sandbox,
        m: &Mutation,
        timeout: Duration,
    ) -> Observation {
        let Some(edition) = self.editions.get(&m.package) else {
            return Observation {
                baseline: Evidence::new(
                    "unsupported",
                    "Cargo did not identify one edition for this package and its library and binary targets.",
                ),
                changed: None,
            };
        };
        let cache = match observer {
            Observer::Pbt => &mut self.pbt,
            Observer::Lean => &mut self.lean,
        };
        let baseline = cache
            .entry((m.package.clone(), m.file.clone(), m.function.clone()))
            .or_insert_with(|| {
                let mut original = observe(observer, sandbox, m, false, timeout, edition);
                if original.status == "caught" {
                    original.status = "failed";
                    original.reason = "The original function failed before any change.".into();
                }
                original
            })
            .clone();
        let changed = (baseline.status == "passed")
            .then(|| observe(observer, sandbox, m, true, timeout, edition));
        Observation { baseline, changed }
    }
}

fn observe(
    observer: Observer,
    sandbox: &Sandbox,
    m: &Mutation,
    changed: bool,
    timeout: Duration,
    edition: &str,
) -> Evidence {
    let run = || {
        let work = working_copy(sandbox, changed.then_some(m))?;
        let original = sandbox.pristine().join(&m.file);
        let cli = env::current_exe().map_err(|e| e.to_string())?;
        let function = m.function.as_deref();
        let cmd = match observer.command(
            &cli,
            &original,
            Path::new(&m.file),
            function,
            timeout,
            edition,
        ) {
            Ok(cmd) => cmd,
            Err(reason) => return Ok(Evidence::new("unsupported", reason)),
        };
        let output = work.run(cmd, timeout)?;
        if output.timed_out {
            return Ok(Evidence::new("timeout", "the selected observer timed out"));
        }
        if output.truncated {
            return Ok(Evidence::new(
                "error",
                "observer output exceeded the capture limit",
            ));
        }
        Ok(observer.evaluate(output.code, &output.stdout, function, edition))
    };
    run().unwrap_or_else(|reason: String| Evidence::new("error", reason))
}
