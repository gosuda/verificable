mod doctor;
mod init;

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read},
    process::ExitCode,
    time::Duration,
};
use verificable::{Error, Scan, Scope, Verifier};

const HELP: &str = concat!(
    "\
cargo verificable [--strict|--function NAME] [--keep NEW_DIR] [--timeout SECONDS] [--no-cache] [--verbose] [--] FILE.rs
cargo verificable doctor
cargo verificable scan [--json] [--function NAME] [--] FILE.rs
cargo verificable init [--function NAME] [--] [FILE.rs]
cargo verificable {--help|--version|--print-skill}

Verify explicit hax_lib contracts or panic freedom for closed scalar targets.
scan inventories targets and exclusions without proof tools or verification.
doctor checks local prerequisites offline. It does not install tools or run proofs.
Use native Linux GNU x86-64/arm64 or macOS arm64 for proofs. On Windows use WSL.
--function selects exactly one source name. --strict requires a standalone file.
Automatic partial verification reports its exclusions and exits 4.
Use - for stdin. Mixed and incomplete contracts are rejected.
Proofs require cargo-hax 0.5.1, rustup, elan/Lake, Git, curl and a C toolchain.
First use downloads tools and dependencies. The default timeout is 2700 seconds.
--keep retains the workspace and logs after input validation.
--no-cache builds dependencies in the fresh workspace instead of sharing them.
--print-skill prints the bundled Agent Skill without running verification.
init registers a cargo test for FILE.rs (default src/lib.rs) in the current package.
Run cargo add --dev 'verificable@=",
    env!("CARGO_PKG_VERSION"),
    "' first. init itself does not verify the file.

Exit codes: 0 success, 1 open proof, 2 usage or input, 3 tool or evidence error,
4 partial coverage, 124 timeout."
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
    let usage = || (2, HELP.to_owned());
    if args.peek().is_some_and(|a| a == "doctor") {
        if args.len() != 1 {
            return Err(usage());
        }
        return doctor::run();
    }
    if args.peek().is_some_and(|a| a == "init") {
        args.next();
        let function = if args.peek().is_some_and(|arg| arg == "--function") {
            args.next();
            Some(function_name(args.next()).ok_or_else(usage)?)
        } else {
            None
        };
        let path = match (args.next(), args.next(), args.next()) {
            (None, None, None) => OsString::from("src/lib.rs"),
            (Some(path), None, None) if !path.as_encoded_bytes().starts_with(b"-") => path,
            (Some(separator), Some(path), None) if separator == "--" => path,
            _ => return Err(usage()),
        };
        return init::register(path.as_ref(), function.as_deref()).map_err(|message| (2, message));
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
    let inspect = args.peek().is_some_and(|s| s == "scan");
    if inspect {
        args.next();
    }
    let mut json = false;
    let mut strict = false;
    let mut function = None;
    let mut verifier = Verifier::default();
    let mut file: Option<OsString> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if file.is_none() && args.len() == 1 => {
                file = args.next();
                break;
            }
            Some("--json") if inspect && !json => json = true,
            Some("--strict") if !inspect && !strict && function.is_none() => strict = true,
            Some("--function") if !strict && function.is_none() => {
                function = Some(function_name(args.next()).ok_or_else(usage)?);
            }
            Some("--verbose") if !inspect => verifier.verbose = true,
            Some("--no-cache") if !inspect => verifier.reuse_dependencies = false,
            Some("--keep") if !inspect => {
                verifier.keep = Some(args.next().ok_or_else(usage)?.into())
            }
            Some("--timeout") if !inspect => {
                let seconds = args
                    .next()
                    .and_then(|s| s.to_str()?.parse().ok())
                    .filter(|s| *s > 0)
                    .ok_or_else(usage)?;
                verifier.timeout = Duration::from_secs(seconds);
            }
            Some(s) if s != "-" && s.starts_with('-') => return Err(usage()),
            _ if file.is_none() => file = Some(arg),
            _ => return Err(usage()),
        }
    }
    let path = file.ok_or_else(usage)?;
    let source = if path == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text).map(|_| text)
    } else {
        fs::read_to_string(&path)
    }
    .map_err(|error| (2, format!("cannot read {path:?}: {error}")))?;
    let function = function.as_deref();
    if inspect {
        return inspect_source(&source, function, json);
    }
    // Report changes to the temporary Rust input even when an external tool
    // subsequently fails or the contract leaves a goal open.
    if let Ok(scan) = verificable::scan(&source, function)
        && scan.blockers.is_empty()
    {
        diagnostics(&scan);
    }
    let (report, scope) = if strict {
        (verifier.verify(&source).map_err(failure)?, Scope::File)
    } else {
        let selected = verifier
            .verify_selected(&source, function)
            .map_err(failure)?;
        if selected.scan.scope != Scope::File
            || selected.scan.targets.iter().any(|t| t.name != t.extracted)
        {
            describe(&selected.scan);
        }
        (selected.report, selected.scan.scope)
    };
    for theorem in &report.theorems {
        println!(
            "verified {} goals={} axioms={} closed_by={} mode={}",
            theorem.name,
            theorem.conditions,
            theorem.axioms.join(","),
            if theorem.used_vrml() {
                "vrml"
            } else {
                "hax_mvcgen"
            },
            report.mode
        );
    }
    println!(
        "replayed {} theorem(s) vrml={}",
        report.theorems.len(),
        if report.rungs.is_empty() {
            "unused".to_string()
        } else {
            report.rungs.join(",")
        }
    );
    if scope == Scope::Partial {
        return Err((
            4,
            "partial verification only. Review exclusions or select a specific --function".into(),
        ));
    }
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
    let code = match &error {
        Error::OpenGoals { .. } => 1,
        Error::Input(_) | Error::Syntax(_) => 2,
        Error::Timeout(_) => 124,
        _ => 3,
    };
    (code, error.to_string())
}

fn diagnostics(scan: &Scan) {
    for target in &scan.targets {
        if target.requires {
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
    let scan = verificable::scan(source, function).map_err(|error| {
        if json {
            println!(
                "{}",
                serde_json::json!({"status":"scan", "verified":false, "scope":null,
                "targets":[], "excluded":[], "blockers":[error.to_string()]})
            );
        }
        failure(error)
    })?;
    if json {
        println!("{}", scan.json());
    } else {
        println!("scan only, no proofs run");
        describe(&scan);
        diagnostics(&scan);
    }
    if !scan.blockers.is_empty() {
        return Err((2, scan.blockers.join("; ")));
    }
    Ok(())
}
