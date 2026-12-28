mod init;

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read},
    process::ExitCode,
    time::Duration,
};
use verificable::{Error, Verifier};

const HELP: &str = "\
cargo verificable [--keep NEW_DIR] [--timeout SECONDS] [--no-cache] [--verbose] [--] FILE.rs
cargo verificable init [--] [FILE.rs]
cargo verificable {--help|--version|--print-skill}

Verify explicit hax_lib contracts or panic freedom in a wholly unannotated file.
Use - for stdin. Mixed and incomplete contracts are rejected.
Requires cargo-hax 0.5.1, rustup, elan/Lake, Git and a C toolchain.
First use downloads tools and dependencies. The default timeout is 2700 seconds.
--keep retains the workspace and logs after input validation.
--no-cache builds dependencies in the fresh workspace instead of sharing them.
--print-skill prints the bundled Agent Skill without running verification.
init registers a cargo test for FILE.rs (default src/lib.rs) in the current package.
Run cargo add --dev verificable first. init itself does not verify the file.

Exit codes: 0 success, 1 open proof, 2 usage or input, 3 tool or evidence error,
124 timeout.";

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
    if args.peek().is_some_and(|a| a == "init") {
        args.next();
        let path = match (args.next(), args.next(), args.next()) {
            (None, None, None) => OsString::from("src/lib.rs"),
            (Some(path), None, None) if !path.as_encoded_bytes().starts_with(b"-") => path,
            (Some(separator), Some(path), None) if separator == "--" => path,
            _ => return Err(usage()),
        };
        return init::register(path.as_ref()).map_err(|message| (2, message));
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
    let mut verifier = Verifier::default();
    let mut file: Option<OsString> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if file.is_none() && args.len() == 1 => {
                file = args.next();
                break;
            }
            Some("--verbose") => verifier.verbose = true,
            Some("--no-cache") => verifier.reuse_dependencies = false,
            Some("--keep") => verifier.keep = Some(args.next().ok_or_else(usage)?.into()),
            Some("--timeout") => {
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
    let report = verifier.verify(&source).map_err(|error| {
        let code = match &error {
            Error::OpenGoals { .. } => 1,
            Error::Input(_) | Error::Syntax(_) => 2,
            Error::Timeout(_) => 124,
            _ => 3,
        };
        (code, error.to_string())
    })?;
    for theorem in &report.theorems {
        println!(
            "verified {} goals={} axioms={} mode={}",
            theorem.name,
            theorem.conditions,
            theorem.axioms.join(","),
            report.mode
        );
    }
    println!(
        "replayed {} theorem(s) vrml={}",
        report.theorems.len(),
        report.rungs.join(",")
    );
    Ok(())
}
