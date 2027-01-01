//! `cargo verificable test`. Output never uses the words of a proof result
//! for a function that was only tested.
mod coverage;
mod examples;
mod project;
mod search;

use super::output;
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};
use verificable::testing::{
    CallTestReport, CodeCoverage, Edition, TestReport, Tester, dst::Options,
    multiple::MultipleReport,
};

const USAGE: &str = "usage: cargo verificable test [--json] [--examples DIR | --no-examples] [--coverage [--lcov NEW_FILE]] [--prove | --pbt] [--function NAME] [--cases N] [--miri-cases N] [--seed N] [--edition YEAR] [--replay TOKEN] [--dst-replay TOKEN] [--timeout SECONDS] [--keep NEW_DIR] [--no-cache] [--verbose] [--] [FILE.rs]\n       cargo verificable test --pbt --check-calls --function NAME [--json] [--replay TOKEN] [--] FILE.rs\n       cargo verificable test --pbt --function NAME [--max-failures N] [--classify LABEL=EXPR] [--cover LABEL:COUNT|LABEL:N/D] [--target EXPR] FILE.rs";

struct Request {
    tester: Tester,
    search: search::Search,
    examples: bool,
    directory: Option<PathBuf>,
    pbt: bool,
    check_calls: bool,
    dst: Options,
    function: Option<String>,
    path: Option<OsString>,
    file_option: Option<String>,
    lcov: Option<PathBuf>,
}

/// Only test commands accept instantiations. Tester parses and validates
/// them before generating code or a registration.
pub(super) fn function_name(arg: Option<OsString>) -> Option<String> {
    let arg = arg?;
    if arg.to_str()?.contains('<') {
        arg.into_string().ok()
    } else {
        super::function_name(Some(arg))
    }
}

fn parse(args: Vec<OsString>) -> Option<Request> {
    let mut tester = Tester::default();
    let mut search = search::Search::default();
    let mut directory = None;
    let mut examples = true;
    let mut pbt = false;
    let mut check_calls = false;
    let mut dst = Options::default();
    let mut function = None;
    let mut path = None;
    let mut lcov = None;
    let mut seen = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.to_str().map(str::to_owned);
        if let Some(flag) = text.as_deref().filter(|s| s.starts_with("--")) {
            if !matches!(flag, "--classify" | "--cover") && seen.iter().any(|s| s == flag) {
                return None;
            }
            seen.push(flag.to_owned());
        }
        let number = |arg: Option<OsString>| arg?.to_str()?.parse::<u64>().ok();
        match text.as_deref() {
            Some("--") if path.is_none() && args.len() == 1 => {
                path = args.next();
                break;
            }
            Some("--json") => {}
            Some("--no-examples") => examples = false,
            Some("--examples") => {
                let path = PathBuf::from(args.next()?);
                if !path.is_absolute() {
                    return None;
                }
                directory = Some(path);
            }
            Some(flag @ ("--max-failures" | "--classify" | "--cover" | "--target")) => {
                search.option(flag, args.next()?.to_str()?)?;
            }
            Some("--coverage") => tester.coverage = true,
            Some("--lcov") => {
                let value = args.next()?;
                if value.is_empty() || value == "-" || value.as_encoded_bytes().starts_with(b"--") {
                    return None;
                }
                lcov = Some(PathBuf::from(value));
            }
            Some("--prove") => tester.prove = true,
            Some("--pbt") => pbt = true,
            Some("--check-calls") => check_calls = true,
            Some("--no-cache") => tester.verifier.reuse_dependencies = false,
            Some("--verbose") => tester.verifier.verbose = true,
            Some("--function") => function = Some(function_name(args.next())?),
            Some("--cases") => {
                let cases = number(args.next()).filter(|n| (1..=10_000_000).contains(n))?;
                tester.cases = cases as usize;
                dst.cases = Some(tester.cases);
            }
            Some("--miri-cases") => {
                let cases = number(args.next()).filter(|n| (1..=1_000_000).contains(n))?;
                tester.miri_cases = cases as usize;
            }
            Some("--edition") => tester.edition = Edition::named(args.next()?.to_str()?)?,
            Some("--seed") => {
                tester.seed = number(args.next())?;
                dst.seed = Some(tester.seed);
            }
            Some("--dst-replay") => dst.replay = Some(args.next()?.into_string().ok()?),
            Some("--replay") => tester.replay = Some(args.next()?.into_string().ok()?),
            Some("--keep") => tester.verifier.keep = Some(args.next()?.into()),
            Some("--timeout") => {
                let seconds = number(args.next()).filter(|n| *n > 0)?;
                tester.verifier.timeout = Duration::from_secs(seconds);
            }
            Some(s) if s != "-" && s.starts_with('-') => return None,
            _ if path.is_none() => path = Some(arg),
            _ => return None,
        }
    }
    if lcov.is_some() && !tester.coverage {
        return None;
    }
    if dst.replay.is_some()
        && (path.is_some()
            || seen.iter().any(|flag| {
                !matches!(
                    flag.as_str(),
                    "--dst-replay"
                        | "--json"
                        | "--verbose"
                        | "--timeout"
                        | "--no-cache"
                        | "--coverage"
                        | "--lcov"
                )
            }))
    {
        return None;
    }
    if pbt && (tester.prove || function.is_none() || path.is_none()) {
        return None;
    }
    if check_calls && (!pbt || path.as_ref().is_some_and(|file| file == "-")) {
        return None;
    }
    if search.active()
        && (!pbt
            || tester.coverage
            || check_calls
            || tester.replay.is_some()
            || path.as_ref().is_some_and(|file| file == "-"))
    {
        return None;
    }
    let eligible = path.as_ref().is_some_and(|path| path != "-")
        && !check_calls
        && !tester.coverage
        && tester.replay.is_none()
        && tester.verifier.keep.is_none()
        && tester.verifier.reuse_dependencies;
    if directory.is_some() && (!eligible || !examples) || (!examples && path.is_none()) {
        return None;
    }
    let local =
        std::env::var_os("CI").is_none() && std::env::var_os("VERIFICABLE_CHECK_ACTIVE").is_none();
    Some(Request {
        examples: eligible && examples && (directory.is_some() || local),
        directory,
        search,
        tester,
        pbt,
        check_calls,
        dst,
        function,
        path,
        lcov,
        file_option: seen.into_iter().find(|flag| {
            matches!(
                flag.as_str(),
                "--edition" | "--function" | "--replay" | "--keep"
            )
        }),
    })
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    // A usage error can precede --json. A path after -- is never a flag.
    let json = args
        .iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--json");
    let request = parse(args);
    let coverage = request.as_ref().is_some_and(|r| r.tester.coverage);
    let export = request.as_ref().is_some_and(|r| r.lcov.is_some());
    let reject = |kind: &str, message: String| {
        let coverage = coverage.then(CodeCoverage::rejected);
        let export = export.then(coverage::Export::empty);
        if json {
            let mut value = invalid(kind, &message);
            if let Some(coverage) = coverage {
                value["code_coverage"] = coverage.json();
            }
            if let Some(export) = export {
                value["lcov"] = export.json();
            }
            println!("{value}");
        } else if let Some(coverage) = coverage {
            println!("file {coverage}");
            if let Some(export) = export {
                println!("{export}");
            }
        }
        Err((2, message))
    };
    let Some(Request {
        examples,
        directory,
        search,
        tester,
        pbt,
        check_calls,
        dst,
        function,
        path,
        file_option,
        lcov,
    }) = request
    else {
        return reject("usage", USAGE.into());
    };
    if tester.coverage || search.active() {
        verificable::incremental::bypass();
    }
    let Some(file) = path else {
        return project::run(&tester, dst, json, file_option.as_deref(), lcov.as_deref());
    };
    let source = if file == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text).map(|_| text)
    } else {
        fs::read_to_string(&file)
    };
    let source = match source {
        Ok(source) => source,
        Err(error) if json => {
            drop(error);
            return reject("read", "Could not read the Rust input as UTF-8.".into());
        }
        Err(error) => return reject("read", format!("cannot read {:?}: {error}", file)),
    };
    if check_calls && let Some(name) = function.as_deref() {
        return match tester.sample_with_calls(&source, name) {
            Ok(report) => finish(&report.report, Details::Calls(&report), &file, json, None),
            Err(error) => reject("input", error.to_string()),
        };
    }
    if search.active()
        && let Some(name) = function.as_deref()
    {
        let database = if examples {
            match verificable::testing::corpus::examples::Database::open(
                Path::new(&file),
                tester.edition,
                directory.as_deref(),
            ) {
                Ok(db) => db,
                Err(error) => return reject("input", error.to_string()),
            }
        } else {
            None
        };
        return match search.run(&tester, &source, name, database.as_ref()) {
            Ok(report) => finish(&report.report, Details::Search(&report), &file, json, None),
            Err(error) => reject("input", error.to_string()),
        };
    }
    if examples {
        return match examples::run(
            &tester,
            &source,
            Path::new(&file),
            function.as_deref(),
            pbt,
            directory.as_deref(),
        ) {
            Ok((report, summary)) => {
                finish(&report, Details::Examples(&summary), &file, json, None)
            }
            Err(error) => reject("input", error.to_string()),
        };
    }
    let result = match (pbt, function.as_deref()) {
        (true, Some(name)) => tester.sample(&source, name),
        _ => tester.test(&source, function.as_deref()),
    };
    match result {
        Ok(report) => finish(&report, Details::Plain, &file, json, lcov.as_deref()),
        Err(error) => reject("input", error.to_string()),
    }
}

enum Details<'a> {
    Plain,
    Examples(&'a examples::Summary),
    Calls(&'a CallTestReport),
    Search(&'a MultipleReport),
}

fn finish(
    report: &TestReport,
    details: Details<'_>,
    file: &OsStr,
    json: bool,
    lcov: Option<&Path>,
) -> Result<(), (u8, String)> {
    let code = report.exit_code();
    let export = lcov.map(|path| {
        let files = report
            .code_coverage
            .as_deref()
            .map(|c| (Path::new(file), c));
        coverage::export(path, files)
    });
    if json {
        let mut value = match details {
            Details::Plain | Details::Examples(_) => report.json(),
            Details::Calls(calls) => calls.json(),
            Details::Search(search) => search.json(),
        };
        if let Details::Examples(summary) = details
            && !summary.is_empty()
        {
            value["examples"] = summary.json();
        }
        if let Some(error) = &report.error {
            value["error"] = output::diagnostic(error);
        }
        if let Some(export) = &export {
            value["lcov"] = export.json();
        }
        verificable::incremental::annotate(&mut value);
        println!("{value}");
    } else {
        let path = file.to_string_lossy();
        let text = match details {
            Details::Plain | Details::Examples(_) => report.text(&path),
            Details::Calls(calls) => calls.text(&path),
            Details::Search(search) => search.text(&path),
        };
        print!("{text}");
        if let Details::Examples(summary) = details
            && !summary.is_empty()
        {
            println!("{summary}");
        }
    }
    if !json && let Some(export) = export {
        println!("{export}");
    }
    match (code, &report.error) {
        (0, _) => Ok(()),
        (_, Some(error)) => Err((code, error.to_string())),
        _ => Err((code, format!("{} (exit code {code})", report.status()))),
    }
}

fn invalid(kind: &str, message: &str) -> Value {
    json!({
        "status": "input_error", "exit_code": 2, "verified": false, "file_verified": false,
        "version": env!("CARGO_PKG_VERSION"), "scope": null, "seed": null, "edition": null, "targets": [],
        "error": {"kind": kind, "stage": null, "message": message},
    })
}
