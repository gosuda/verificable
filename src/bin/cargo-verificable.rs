mod challenge;
mod check;
mod compare;
mod corpus;
mod doctor;
mod evidence;
mod fault;
mod generalize;
mod init;
mod inventory;
mod mutate;
mod output;
mod reuse;
mod testing;
mod timeline;

use output::Failure;
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read},
    process::ExitCode,
    time::Duration,
};
use verificable::{CallGraph, Error, Scan, Scope, SelectionReport, Verifier, testing::Edition};

const HELP: &str = concat!(
    "\
cargo verificable [--json] [--inspect] [--strict|--function NAME] [--edition 2021|2024] [--keep NEW_DIR] [--timeout SECONDS] [--no-cache] [--verbose] [--] FILE.rs
cargo verificable doctor
cargo verificable check [--workspace] [--in-diff FILE] [--limit N] [--timeout SECONDS] [--cases N] [--seed N] [--json]
cargo verificable inventory --trusted [--package NAME] [--lib | --bin NAME] [--target TRIPLE] [--features LIST] [--no-default-features] [--all-features] [--release] [--prove [--timeout SECONDS]] [--required FILE] [--json]
cargo verificable timeline [--scenario [PACKAGE::]NAME] [--format text|html] [--] FILE
cargo verificable corpus save --from REPORT.json --dir DIR TARGET [--failure N] [--json]
cargo verificable corpus run --dir DIR TARGET [--json]
cargo verificable generalize [--json] [--test NAME | --all-tests [--write | --replace]]
cargo verificable mutate [--json] [--list | --suggest] [--package NAME | --workspace] [--file GLOB] [--in-diff FILE] [--lib | --test NAME] [--limit N] [--timeout SECONDS] [--pbt] [--lean] [--compare BEFORE.json] [--id ID]
cargo verificable fault [--list | --run] [--file PATH | --in-diff FILE] [--workspace | --package NAME] [--resume FILE] [--lib | --test NAME] [--limit N] [--timeout SECONDS] [--id ID] [--nth N] [--action ACTION] [--json]
cargo verificable test [--json] [--examples DIR | --no-examples] [--coverage [--lcov NEW_FILE]] [--prove | --pbt [--check-calls]] [--function NAME] [--cases N] [--miri-cases N] [--seed N] [--edition YEAR] [--replay TOKEN] [--dst-replay TOKEN] [--timeout SECONDS] [--keep NEW_DIR] [--no-cache] [--verbose] [--] [FILE.rs]
cargo verificable scan [--json] [--function NAME] [--] FILE.rs
cargo verificable evidence [--json] [--context FILE] [--include-private] [--] REPORT
cargo verificable challenge [--function NAME] [--examples FILE.json] [--timeout SECONDS] [--json] [--] FILE.rs
cargo verificable compare --baseline OLD.rs [--json] [--recheck [--edition 2021|2024]] [--function NAME] [--] NEW.rs
cargo verificable compare --baseline OLD.rs --behavior [--function NAME] [--json] [--cases N] [--seed N] [--replay TOKEN] [--edition YEAR] [--timeout SECONDS] [--] NEW.rs
cargo verificable init [--test] [--function NAME] [--] [FILE.rs]
cargo verificable init --automation [--check] [--write] [--json]
cargo verificable update-reduced [--apply]
cargo verificable {--help|--version|--print-skill}

Verify explicit hax_lib contracts or panic freedom for closed scalar targets.
File proofs and compare --recheck default to Rust 2024. Use --edition 2021 for Rust 2021.
Rust 2018 is supported for testing only.
--json returns one result. Only file_verified=true covers the whole file.
scan inventories targets and exclusions without proof tools or verification.
challenge compares a scalar contract and its alternatives with reviewed examples.
evidence converts one saved report to JSON without running a check.
generalize and generalize --all-tests preview ordinary Rust tests without writing.
--test NAME previews one Cargo integration target. Changes require --all-tests.
generalize --json lists each decision and counts confirmed changes separately.
generalize --all-tests --write adds property tests beside the originals.
generalize --all-tests --replace keeps each example as a regression in place.
Both changes run Cargo tests first. Only use them on trusted projects.
Shared files and edits that change init's production exclusions need review.
check runs Cargo tests, then reports each of the five methods on a trusted workspace.
Use check --help for changed lines, a shared timeout and exit codes.
mutate uses cargo-mutants 27.1.0 to check which implementation changes tests catch.
Use mutate --list to preview and mutate --help for test scope and exit codes.
mutate --suggest checks possible regression tests for missed edits in copies.
fault lists possible faults. Use --run only on trusted projects to inject in copies.
timeline renders a saved project report or fault trace locally. It runs no tests.
corpus saves a failing input or scenario for regression tests. See corpus --help.
inventory runs Cargo for one trusted target. Use --help for build and proof scope.
Register named I/O failures, short writes and lost responses with testing::fault.
test runs contracts as property-based tests on functions that cannot be proved.
test --pbt --function NAME FILE.rs also samples a proof candidate. It never verifies it.
File tests retry private counterexamples before sampling locally. Use --no-examples
to skip history or --examples DIR for an absolute private directory outside a checkout.
For one synchronous sample, --max-failures N confirms up to 16 distinct failures.
Use --classify LABEL=EXPR and --cover LABEL:COUNT or LABEL:N/D on scalar inputs.
Use --target EXPR to maximize an observed integer score on passing inputs.
Use test --coverage for native line and region counts. --lcov NEW_FILE exports lines.
Coverage reruns passing native tests and their contracts. External effects can repeat.
Use test --pbt --check-calls --function NAME FILE.rs to test each reached
helper precondition. Repeat with --replay TOKEN to check the same input.
Use test --function 'id::<u8>' id.rs to test one concrete generic function.
File tests using tokio::select! run on Tokio. --replay retries the input only.
Shuttle still checks supported uses of tokio::sync::Mutex and yield_now.
Without FILE.rs, test follows modules from Cargo library and binary targets.
It compiles each file separately and can call main. Only test trusted code.
Project mode also runs direct dst_test! scenarios in tests/verificable_dst.rs.
Enable the tokio feature for dst_test! with tokio (inputs) or sim (controlled paths).
Only use trusted projects and dependencies. Cargo builds this test with --frozen.
When a token is available, use --dst-replay TOKEN without a file or --prove.
It replays a controlled path or retries the input on real Tokio or Turmoil.
For test, --function, --replay, --keep and --edition require a file.
Async tests check overlapping calls and cancellation when the model applies.
The first run may download pinned crates.
It executes your code. tested means that no tried input failed. It is not a proof.
--prove attempts eligible proofs after the required tests in each file pass.
compare checks contracts and scope against a reviewed file without running proofs.
--behavior tests shared inputs on trusted files and compares results, panics and
mutable arguments. Replay one difference with --function NAME --replay TOKEN.
--recheck asks Lean to prove the baseline contracts on the current implementation.
Exit 5 means the comparison needs independent review, even after a successful recheck.
doctor checks local prerequisites offline. It does not install tools or run proofs.
Use native Linux GNU x86-64/arm64 or macOS arm64 for proofs. On Windows use WSL.
Proofs with --function select one root and all its same-file scalar dependencies.
Calls in scalar expressions take and return bool, u8, u16, u32 or u64 by value.
Each helper needs its own proof. Calls in contracts, recursion and imports are unsupported.
For a proof target, --replay checks one recorded test. Run --prove separately.
--inspect runs a fresh proof and shows checked Lean declarations, types, definitions
and axioms. Look for semantic_correct on supported unsigned and Boolean expressions.
The listing may contain private code and contracts.
--strict requires a standalone file without helper calls.
Automatic partial verification reports its exclusions and exits 4.
Use - for stdin. Mixed and incomplete contracts are rejected.
Proofs require cargo-hax 0.5.1, rustup, elan/Lake, Git, curl and a C toolchain.
The first proof can download several GB. The default timeout is 2700 seconds.
--keep retains the workspace and logs after input validation.
--no-cache builds dependencies in the fresh workspace instead of sharing them.
For check, proofs, test, inventory --prove, compare --recheck, mutate and fault --run:
--incremental (default) reuses matching successes from trusted, deterministic runs.
--fresh forces a new run and replaces the selected successes. Set VERIFICABLE_INCREMENTAL=off
to disable both reads and writes. --keep, --no-cache and replays always run fresh.
Only use VERIFICABLE_INCREMENTAL_DIR outside a checkout with trusted writers.
Set VERIFICABLE_TEST_ENV to pass comma-separated names to trusted project test runs.
--print-skill prints the bundled Agent Skill without running verification.
init registers a cargo test for FILE.rs (default src/lib.rs) in the current package.
Run cargo add --dev 'verificable@=",
    env!("CARGO_PKG_VERSION"),
    "' first. init itself does not verify the file.
init --test registers a test that also runs the property-based tests.
init --automation previews advisory PR checks for mutations and faults.
Use init --automation --check for one advisory job that reports all five methods.
Add --write to install them in a new workflow.
update-reduced previews changes to the generated test. Only --apply writes them.
Review contract changes before applying. Run cargo test to verify the result.
scan and registration comparisons require no hax or Lean build.

Exit codes: 0 success, 1 open proof, 2 usage or input, 3 tool or evidence error,
4 partial coverage, 5 review required, 6 tested without a proof, 7 failing input found,
8 required test or proof missing, 124 timeout."
);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("verificable: {message}");
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, String)> {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|a| a == "verificable") {
        args.next();
    }
    reuse::run(args.collect(), dispatch)
}

fn dispatch(args: Vec<OsString>) -> Result<(), (u8, String)> {
    let mut args = args.into_iter().peekable();
    let usage = || (2, HELP.to_owned());
    type Command = fn(Vec<OsString>) -> Result<(), (u8, String)>;
    let command: Option<Command> = match args.peek().and_then(|arg| arg.to_str()) {
        Some("challenge") => Some(challenge::run),
        Some("evidence") => Some(evidence::run),
        Some("check") => Some(check::run),
        Some("compare") => Some(compare::run),
        Some("fault") => Some(fault::run),
        Some("corpus") => Some(corpus::run),
        Some("generalize") => Some(generalize::run),
        Some("inventory") => Some(inventory::run),
        Some("mutate") => Some(mutate::run),
        Some("test") => Some(testing::run),
        Some("timeline") => Some(timeline::run),
        _ => None,
    };
    if let Some(run_command) = command {
        args.next();
        return run_command(args.collect());
    }
    if args.peek().is_some_and(|a| a == "update-reduced") {
        args.next();
        let apply = match (args.next(), args.next()) {
            (None, None) => false,
            (Some(flag), None) if flag == "--apply" => true,
            _ => return Err(usage()),
        };
        return init::update_reduced(apply).map_err(|message| (2, message));
    }
    if args.peek().is_some_and(|a| a == "doctor") {
        if args.len() != 1 {
            return Err(usage());
        }
        return doctor::run();
    }
    if args.peek().is_some_and(|a| a == "init") {
        args.next();
        if args.peek().is_some_and(|arg| arg == "--automation") {
            args.next();
            return init::automation::run(args.collect());
        }
        let tested = args.peek().is_some_and(|arg| arg == "--test");
        let register = if tested {
            args.next();
            init::register_tested
        } else {
            init::register
        };
        let function = if args.peek().is_some_and(|arg| arg == "--function") {
            args.next();
            let name = if tested {
                testing::function_name
            } else {
                function_name
            };
            Some(name(args.next()).ok_or_else(usage)?)
        } else {
            None
        };
        let path = match (args.next(), args.next(), args.next()) {
            (None, None, None) => OsString::from("src/lib.rs"),
            (Some(path), None, None) if !path.as_encoded_bytes().starts_with(b"-") => path,
            (Some(separator), Some(path), None) if separator == "--" => path,
            _ => return Err(usage()),
        };
        return register(path.as_ref(), function.as_deref()).map_err(|message| (2, message));
    }
    if args.len() == 1 {
        match args.peek().and_then(|arg| arg.to_str()) {
            Some("-h" | "--help") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("-V" | "--version") => {
                println!("verificable {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--print-skill") => {
                print!("{}", include_str!("../../skills/verificable/SKILL.md"));
                return Ok(());
            }
            _ => {}
        }
    }
    let scanning = args.peek().is_some_and(|s| s == "scan");
    if scanning {
        args.next();
    }
    // A usage error can precede --json. Never interpret a literal path after -- as a flag.
    let args: Vec<_> = args.collect();
    let requested_json = !scanning
        && args
            .iter()
            .take_while(|a| *a != "--")
            .any(|a| a == "--json");
    let invalid = |reason: Option<&'static str>| {
        if requested_json {
            let message = reason.unwrap_or("Invalid arguments. See cargo verificable --help.");
            output::reject(false, None, Failure::Usage(message), None)
        } else {
            (2, reason.unwrap_or(HELP).to_owned())
        }
    };
    let request_usage = || invalid(None);
    let mut args = args.into_iter();
    let mut json = false;
    let mut strict = false;
    let mut show_claims = false;
    let mut function = None;
    let mut edition = None;
    let mut verifier = Verifier::default();
    let mut file: Option<OsString> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if file.is_none() && args.len() == 1 => {
                file = args.next();
                break;
            }
            Some("--json") if !json => json = true,
            Some("--inspect") if !scanning && !show_claims => show_claims = true,
            Some("--strict") if !scanning && !strict && function.is_none() => strict = true,
            Some("--function") if !strict && function.is_none() => {
                function = Some(function_name(args.next()).ok_or_else(request_usage)?);
            }
            Some("--edition") if !scanning => {
                set_proof_edition(&mut edition, args.next())
                    .map_err(|reason| invalid(Some(reason)))?;
            }
            Some("--verbose") if !scanning => verifier.verbose = true,
            Some("--no-cache") if !scanning => verifier.reuse_dependencies = false,
            Some("--keep") if !scanning => {
                // Never consume --edition as the directory and prove a file
                // named after the year using the default edition.
                let dir = args.next().ok_or_else(request_usage)?;
                if dir.as_encoded_bytes().starts_with(b"--") {
                    return Err(invalid(Some(
                        "--keep needs a directory path. Use ./--name for a directory named --name.",
                    )));
                }
                verifier.keep = Some(dir.into());
            }
            Some("--timeout") if !scanning => {
                let seconds = args
                    .next()
                    .and_then(|s| s.to_str()?.parse().ok())
                    .filter(|s| *s > 0)
                    .ok_or_else(request_usage)?;
                verifier.timeout = Duration::from_secs(seconds);
            }
            Some(s) if s != "-" && s.starts_with('-') => return Err(request_usage()),
            _ if file.is_none() => file = Some(arg),
            _ => return Err(request_usage()),
        }
    }
    let path = file.ok_or_else(request_usage)?;
    let edition = edition.unwrap_or_default();
    let source = if path == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text).map(|_| text)
    } else {
        fs::read_to_string(&path)
    }
    .map_err(|error| {
        if json && !scanning {
            output::reject(strict, None, Failure::Read, Some(edition))
        } else {
            (2, format!("cannot read {path:?}: {error}"))
        }
    })?;
    if scanning {
        inspect_source(&source, function.as_deref(), json)
    } else {
        verify_source(
            &verifier,
            &source,
            function.as_deref(),
            strict,
            json,
            edition,
            show_claims,
        )
    }
}

fn verify_source(
    verifier: &Verifier,
    source: &str,
    function: Option<&str>,
    strict: bool,
    json: bool,
    edition: Edition,
    show_claims: bool,
) -> Result<(), (u8, String)> {
    // Preserve the inventory even when a later stage fails. On success use
    // the exact selection that was sent to the verifier.
    let inventory = verificable::scan_with_calls(source, function).ok();
    if !json
        && let Some(scan) = &inventory
        && scan.blockers.is_empty()
    {
        diagnostics(scan);
    }
    let verify = || {
        if strict {
            // Strict verification does not return an inventory. Match the exact
            // extracted names before associating any assumptions with theorems.
            verifier
                .verify_in_edition(source, edition)
                .and_then(|report| {
                    let scan = inventory
                        .as_ref()
                        .filter(|s| {
                            s.scope == Scope::File
                                && s.blockers.is_empty()
                                && s.targets
                                    .iter()
                                    .map(|t| format!("subject.{}.spec.proof", t.extracted))
                                    .eq(report.theorems.iter().map(|t| t.name.as_str()))
                        })
                        .ok_or_else(|| Error::Evidence("verification inventory mismatch".into()))?;
                    Ok(SelectionReport {
                        scan: scan.scan.clone(),
                        report,
                    })
                })
        } else {
            verifier.verify_selected_in_edition(source, function, edition)
        }
    };
    let (result, listing) = if show_claims {
        verificable::inspect::collect(verify)
    } else {
        (verify(), None)
    };
    let selected = result
        .and_then(|selection| {
            if show_claims {
                output::claims::check(&selection, listing.as_ref())?;
            }
            Ok(selection)
        })
        .map_err(|error| {
            if json {
                output::reject(
                    strict,
                    inventory.as_ref(),
                    Failure::Verify(&error),
                    Some(edition),
                )
            } else {
                if matches!(error, Error::OpenGoals { .. }) {
                    eprintln!("{}", output::open_goals(inventory.as_ref(), &error));
                }
                failure(error)
            }
        })?;
    let Some(graph) = inventory.filter(|graph| graph.scan == selected.scan) else {
        let error = Error::Evidence("proof selection differs from the call inventory".into());
        return Err(if json {
            output::reject(strict, None, Failure::Verify(&error), Some(edition))
        } else {
            failure(error)
        });
    };
    if json {
        return output::verified(strict, &selected, &graph, edition, listing.as_ref());
    }
    let SelectionReport { scan, report } = selected;
    let scope = scan.scope;
    if !strict
        && (scope != Scope::File
            || !graph.calls.is_empty()
            || scan.targets.iter().any(|t| t.name != t.extracted))
    {
        describe_graph(&graph);
    }
    for (theorem, target) in report.theorems.iter().zip(&scan.targets) {
        println!(
            "verified {} goals={} axioms={} {} correspondence=proved closed_by={} mode={}",
            theorem.name,
            theorem.conditions,
            theorem.axioms.join(","),
            target.precondition,
            output::closer(theorem),
            report.mode
        );
    }
    println!(
        "{} {} theorem(s) vrml={}",
        if verificable::incremental::reused_theorems() {
            "replay evidence for"
        } else {
            "replayed"
        },
        report.theorems.len(),
        if report.rungs.is_empty() {
            "unused".to_string()
        } else {
            report.rungs.join(",")
        }
    );
    if let Some(inspection) = listing {
        output::claims::show(&inspection);
    }
    if scope == Scope::Partial {
        return Err((
            Failure::Partial.code(),
            "partial verification only. Review exclusions or select a specific --function".into(),
        ));
    }
    Ok(())
}

fn set_proof_edition(
    edition: &mut Option<Edition>,
    arg: Option<OsString>,
) -> Result<(), &'static str> {
    if edition.is_some() {
        return Err("Specify --edition only once.");
    }
    let year = arg.as_deref().and_then(|s| Edition::named(s.to_str()?));
    if !matches!(year, Some(Edition::Rust2021 | Edition::Rust2024)) {
        return Err(
            "--edition requires 2021 or 2024 for proofs. Rust 2018 is supported for testing only.",
        );
    }
    *edition = year;
    Ok(())
}

fn function_name(arg: Option<OsString>) -> Option<String> {
    let s = arg?.into_string().ok()?;
    s.split("::")
        .all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .then_some(s)
}

fn failure(error: Error) -> (u8, String) {
    (Failure::Verify(&error).code(), error.to_string())
}

fn diagnostics(scan: &Scan) {
    for target in &scan.targets {
        // A panicking assignment is already printed in the scan's blockers.
        if target.requires
            && !matches!(
                target.precondition,
                verificable::Precondition::Panics { .. }
            )
        {
            eprintln!("verificable: {} {}", target.name, target.precondition);
        }
        if target.normalized_postcondition {
            eprintln!(
                "verificable: {} normalized_postcondition=true (typed Boolean equality in temporary Rust input)",
                target.name
            );
        }
    }
}

fn describe_graph(scan: &CallGraph) {
    describe(scan);
    for t in &scan.targets {
        if let Some(contract) = scan.contracts.get(&t.name) {
            let pre = contract
                .requires
                .as_ref()
                .map_or_else(|| "-".to_owned(), |r| format!("{r:?}"));
            println!(
                "contract {} requires={pre} ensures={:?}",
                t.name, contract.ensures
            );
        }
        for site in scan.calls.get(&t.name).into_iter().flatten() {
            let args = site
                .arguments
                .iter()
                .map(|r| format!("{}..{}", r.start, r.end))
                .collect::<Vec<_>>()
                .join(",");
            println!(
                "call {} -> {} bytes={}..{} arguments={args}",
                t.name, site.callee, site.range.start, site.range.end
            );
        }
    }
}

fn describe(scan: &Scan) {
    println!(
        "scope={} targets={} excluded={} (standalone source semantics)",
        scan.scope,
        scan.targets.len(),
        scan.excluded.len()
    );
    if scan.excludes_debug {
        println!("excluded generated Debug formatting impls from Charon extraction");
    }
    for t in &scan.targets {
        let call = t
            .method
            .as_deref()
            .map_or(String::new(), |m| format!(" calls=subject.{m}"));
        println!(
            "target {} line={} bytes={}..{} mode={} requires={} extracted=subject.{}{call} types={}",
            t.name,
            t.line,
            t.start,
            t.end,
            t.mode,
            t.requires,
            t.extracted,
            t.types.join(",")
        );
    }
    for e in &scan.excluded {
        println!(
            "excluded {} {} line={}: {}",
            e.kind, e.name, e.line, e.reason
        );
    }
}

fn inspect_source(source: &str, function: Option<&str>, json: bool) -> Result<(), (u8, String)> {
    let report = CallGraph::scan_diagnostics(source, function).map_err(|error| {
        if json {
            println!(
                "{}",
                serde_json::json!({"status":"scan", "verified":false, "scope":null,
                "targets":[], "excluded":[], "blockers":[error.to_string()]})
            );
        }
        failure(error)
    })?;
    let scan = report.graph();
    if json {
        println!("{}", report.json());
    } else {
        println!("scan only, no proofs run");
        describe_graph(scan);
        diagnostics(scan);
        for (name, panic) in report.panics() {
            eprintln!("verificable: {name} requires {panic}");
        }
    }
    if !scan.blockers.is_empty() {
        return Err((2, scan.blockers.join("; ")));
    }
    Ok(())
}
