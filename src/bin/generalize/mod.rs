//! Generalize ordinary Cargo tests. Discovery is read-only. Changes require
//! both an explicit all-tests scope and exactly one mutation.
mod analyze;
mod apply;
mod generate;
mod project;
mod report;

use std::{ffi::OsString, process::Command};

const USAGE: &str = "\
usage: cargo verificable generalize [--json] [--test NAME | --all-tests [--write | --replace]]

cargo verificable generalize                       preview all tests
cargo verificable generalize --all-tests           same read-only preview
cargo verificable generalize --test refund         preview the refund integration target
cargo verificable generalize --all-tests --write   add property tests beside the originals
cargo verificable generalize --all-tests --replace keep the original name and fixed regression

--json prints one report with per-target decisions, module exclusions and counts.
Only a successful write or replacement counts as applied. Details of errors go to stderr.
Preview follows Cargo's default members, unit tests and integration tests.
Other workspace targets also count when checking for shared sources.
Discovery follows item-level include! paths built from string literals,
concat! and env!(\"CARGO_MANIFEST_DIR\"). A simple macro_rules! declared
earlier in the same module can supply a single literal without arguments.
An unresolved include! holds edits in other members. A final literal such
as \"/cases.rs\" in concat! limits that hold to matching file names.
Visible macro_rules! calls can also forward paths to include!. Check
procedural macros and computed names by hand.
Edits that change production exclusions pinned by init are held for review.
A scalar example needs an explicit relation or an independent hax_lib
postcondition. A fixed answer alone supplies no rule. Supported byte round
trips vary one position at a time in a literal table of 1 to 256 bytes.
Result<(), E> tests must reach a final Ok(()) without return or ?.
Unresolved names and item macros may need manual review. Threads or network
effects need a model for verificable::dst_test! in tests/verificable_dst.rs.
Review suggestions and exclusions. No mode proves a property.

Changes require --all-tests. --test NAME is preview only. Never combine --write
and --replace. Both run the changed tests with Cargo offline in a private copy.
Validation failure leaves the original sources in place.
Only use them on trusted projects. Build scripts, macros and tests can run code.
Rerun a generated test with its ordinary Cargo target and -- --exact NAME.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Preview,
    Write,
    Replace,
}

fn parse(args: Vec<OsString>) -> Result<(Mode, Option<String>), String> {
    let mut args = args.into_iter();
    let mut target = None;
    let mut all = false;
    let mut json = false;
    let mut mode = Mode::Preview;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") if !json => json = true,
            Some("--test") if target.is_none() => {
                let name = args
                    .next()
                    .and_then(|s| s.into_string().ok())
                    .filter(|s| !s.trim().is_empty() && !s.starts_with('-'))
                    .ok_or("--test needs a Cargo integration test target name")?;
                target = Some(name);
            }
            Some("--all-tests") if !all => all = true,
            Some("--write" | "--replace") if mode != Mode::Preview => {
                return Err("choose exactly one of --write or --replace".into());
            }
            Some("--write") => mode = Mode::Write,
            Some("--replace") => mode = Mode::Replace,
            _ => return Err(format!("unknown or repeated option {arg:?}")),
        }
    }
    if all && target.is_some() {
        return Err("--test and --all-tests are mutually exclusive".into());
    }
    if mode != Mode::Preview && !all {
        return Err("--write and --replace require --all-tests. --test is preview only".into());
    }
    Ok((mode, target))
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{USAGE}");
        return Ok(());
    }
    // A usage error can precede --json.
    let json = args.iter().any(|arg| arg == "--json");
    let mut report = report::Report::default();
    let result = execute(args, json, &mut report);
    if json {
        report.print_json(&result);
    }
    result
}

fn execute(
    args: Vec<OsString>,
    json: bool,
    report: &mut report::Report,
) -> Result<(), (u8, String)> {
    let (mode, filter) = parse(args).map_err(|e| (2, format!("{e}\n{USAGE}")))?;
    report.mode = Some(mode);
    let project = project::discover(filter.as_deref()).map_err(|e| (2, e))?;
    if !json && mode == Mode::Preview {
        println!("Read-only preview. No tests run or files changed.");
    }
    let plan = generate::plan(&project, mode, report, json);
    if !json {
        report.print_plan();
    }
    let plan = plan.map_err(|e| (2, e))?;
    if !plan.changes.is_empty() {
        apply::install(&project, &plan).map_err(|e| (3, e))?;
        report.installed(&project.root, &plan);
    }
    if json {
        return Ok(());
    }
    if mode == Mode::Preview {
        println!(
            "Review the properties first. Use --all-tests --write to add tests or --all-tests --replace to keep the regressions in place."
        );
    } else if plan.changes.is_empty() {
        println!("No changes needed.");
    } else {
        println!("Cargo passed. Updated {} file(s).", plan.changes.len());
        for check in &plan.checks {
            println!("Rerun with {}", check.command());
        }
    }
    Ok(())
}
