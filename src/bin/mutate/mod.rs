//! Use cargo-mutants for discovery, then test one edit at a time in fresh
//! Cargo projects so every observer sees the same changed implementation.
pub(super) mod cargo;
#[cfg(test)]
mod check_tests;
mod discover;
mod evidence;
mod incremental;
mod options;
mod report;
pub(super) mod sandbox;
mod suggest;

use cargo::{BuildFailure, Outcome, Trial};
use discover::Mutation;
use evidence::{Evidence, Observer};
use options::Options;
use report::{BACKEND, Observation, Report};
use sandbox::{Sandbox, Work};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

struct Failure {
    code: u8,
    reason: String,
    build: Option<BuildFailure>,
}

impl Failure {
    fn new(code: u8, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
            build: None,
        }
    }

    fn cargo(context: &'static str, stderr: &[u8]) -> Self {
        let build = BuildFailure::from_stderr(stderr);
        let reason = match build.cause {
            cargo::Cause::Unknown => context.to_owned(),
            _ => format!("{} {context}", build.message()),
        };
        Self {
            code: 3,
            reason,
            build: Some(build),
        }
    }
}

fn tool(reason: String) -> Failure {
    Failure::new(3, reason)
}
fn input(reason: String) -> Failure {
    Failure::new(2, reason)
}

fn check_deadline(opts: &Options) -> Result<(), Failure> {
    if opts.remaining().is_zero() {
        Err(Failure::new(124, "mutation time limit reached"))
    } else {
        Ok(())
    }
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{}", options::HELP);
        return Ok(());
    }
    let json = args.iter().any(|s| s == "--json");
    let report = evaluate(args, None);
    if json {
        println!("{}", report.json());
    } else {
        report.print();
    }
    if let Some(failure) = report.failure {
        Err((failure.code, failure.reason))
    } else if report.exit_code == 0 {
        Ok(())
    } else {
        Err((report.exit_code, format!("mutation test {}", report.status)))
    }
}

/// Return the standalone command's JSON without writing to either stream.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "Called by the combined check command when linked")
)]
pub(crate) fn for_check(
    args: Vec<OsString>,
    deadline: Instant,
) -> Result<serde_json::Value, (u8, String)> {
    Ok(evaluate(args, Some(deadline)).json())
}

fn evaluate(args: Vec<OsString>, deadline: Option<Instant>) -> Report {
    let mut report = Report::default();
    let result = match Options::parse(args) {
        Err(reason) => Err(input(format!("{reason}\n{}", options::HELP))),
        Ok(mut options) => {
            options.deadline = deadline;
            let result = execute(&options, &mut report);
            report.options = Some(options);
            result
        }
    };
    (report.status, report.exit_code) = match &result {
        Ok(verdict) => *verdict,
        Err(Failure { code: 2, .. }) => ("input_error", 2),
        Err(Failure { code: 124, .. }) => ("timeout", 124),
        Err(_) => ("tool_error", 3),
    };
    report.failure = result.err();
    if deadline.is_some() && report.exit_code == 124 {
        for row in &mut report.mutants {
            if row.cargo.status == "not_run" {
                row.cargo.reason = "a timeout stopped the campaign before this edit".into();
            }
        }
    }
    report
}

fn backend(sandbox: &Sandbox, cmd: Command, opts: &Options) -> Result<sandbox::Run, Failure> {
    check_deadline(opts)?;
    let work = sandbox.fresh().map_err(tool)?;
    let run = work.run(cmd, opts.remaining()).map_err(|e| tool(format!(
        "cannot run cargo-mutants. Install with cargo install cargo-mutants --version '=27.1.0' --locked. {e}"
    )))?;
    if run.timed_out {
        return Err(Failure::new(124, "cargo-mutants timed out"));
    }
    if run.truncated {
        return Err(tool(
            "cargo-mutants output exceeded the capture limit. Narrow --file or --package".into(),
        ));
    }
    if run.code != Some(0) {
        return Err(Failure::cargo(
            "cargo-mutants discovery failed.",
            &run.stderr,
        ));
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
    check_deadline(opts)?;
    let root = env::current_dir().map_err(|e| input(e.to_string()))?;
    if !root.join("Cargo.toml").is_file() {
        return Err(input(
            "run mutate at a Cargo project root with Cargo.toml".into(),
        ));
    }
    let sandbox = Sandbox::new(&root).map_err(input)?;
    let mut version = Command::new("cargo-mutants");
    version.args(["mutants", "--version"]);
    let output = backend(&sandbox, version, opts)?;
    if String::from_utf8_lossy(&output.stdout).trim() != BACKEND {
        return Err(tool(format!(
            "mutate requires {BACKEND} to interpret source spans"
        )));
    }
    report.backend = Some(BACKEND.to_owned());
    let run = backend(&sandbox, opts.discovery(), opts)?;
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

    check_deadline(opts)?;
    let mut campaign = incremental::Campaign::lookup(&sandbox, opts, &mutations);
    check_deadline(opts)?;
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
            cache.editions = editions(&sandbox.fresh().map_err(tool)?, opts.remaining())?;
        }
        for (i, (m, row)) in mutations.iter().zip(&mut report.mutants).enumerate() {
            check_deadline(opts)?;
            row.cargo = campaign.run(i, || test_mutant(&sandbox, opts, m, &original));
            if !matches!(row.cargo.status, "caught" | "missed") {
                continue;
            }
            if opts.pbt {
                row.pbt = Some(cache.observe(Observer::Pbt, &sandbox, m, opts.remaining()));
            }
            if opts.lean {
                row.lean = Some(cache.observe(Observer::Lean, &sandbox, m, opts.remaining()));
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
    if opts.remaining().is_zero() {
        return Trial::Timeout;
    }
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
    let output = work
        .run(cmd, timeout)
        .map_err(|message| Failure::cargo("Could not run cargo metadata.", message.as_bytes()))?;
    if output.timed_out {
        return Err(Failure::new(124, "cargo metadata timed out"));
    }
    if output.truncated {
        return Err(tool(
            "cargo metadata output exceeded the capture limit".into(),
        ));
    }
    if output.code != Some(0) {
        return Err(Failure::cargo(
            "Could not determine package editions with cargo metadata.",
            &output.stderr,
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
