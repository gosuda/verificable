//! Explicit import and read-only regression runs. No command line from a
//! report is parsed, printed or executed.
use super::output;
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsString};
use verificable::{
    Error,
    testing::{Edition, TestReport, corpus, multiple::MAX_FAILURES},
};

const USAGE: &str = "\
cargo verificable corpus save --from REPORT.json --dir DIR TARGET [--failure N] [--json]
cargo verificable corpus run --dir DIR TARGET [--json]

Choose one target form
  --file FILE.rs --function NAME [--edition 2018|2021|2024]
  --package PACKAGE --scenario NAME

Save one complete failure from cargo verificable test --json. Give the
package-relative file explicitly, even for a report with no source path.
For a multiple failure report, --failure N selects confirmed failure N
(1 through 16) in discovery order. Omit it to save the first failure.
Only a single function report with a failures list accepts --failure.
Use the same edition as the report (default 2024). Registered dst_test!
scenarios use Cargo's package edition. Use a dedicated directory per test.
Only run trusted code and inputs. Review private replay data before committing.
Runs never remove a passing case. Real Tokio retries only the input.
File cases cover safe single-call PBT. Controlled scenarios require the
same decisions and observations. A run never establishes a proof.
Exit 0 for save, 6 for passing cases, 7 for a failure, 8 for stale replay,
2 for invalid input, 3 for a tool or evidence error, 124 for a timeout.";

struct Request<'a> {
    target: corpus::Target<'a>,
    directory: &'a str,
    from: Option<&'a str>,
    failure: Option<usize>,
}

fn parse(args: &[OsString]) -> Option<Request<'_>> {
    let (action, args) = args.split_first()?;
    let mut options = BTreeMap::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let flag = arg.to_str()?;
        let value = if flag == "--json" {
            ""
        } else {
            let text = args.next()?.to_str()?;
            if text.is_empty() || text.starts_with("--") {
                return None;
            }
            text
        };
        if options.insert(flag, value).is_some() {
            return None;
        }
    }
    options.remove("--json");
    let directory = options.remove("--dir")?;
    let from = match action.to_str()? {
        "save" => Some(options.remove("--from")?),
        "run" => None,
        _ => return None,
    };
    let mut failure = None;
    let target = if let Some(file) = options.remove("--file") {
        if from.is_some()
            && let Some(number) = options.remove("--failure")
        {
            let n = number.parse().ok()?;
            if !number.bytes().all(|b| b.is_ascii_digit()) || !(1..=MAX_FAILURES).contains(&n) {
                return None;
            }
            failure = Some(n);
        }
        let edition = Edition::named(options.remove("--edition").unwrap_or("2024"))?;
        corpus::file(file, options.remove("--function")?, edition)
    } else {
        corpus::scenario(options.remove("--package")?, options.remove("--scenario")?)
    };
    options.is_empty().then_some(Request {
        target,
        directory,
        from,
        failure,
    })
}

fn execute(request: Request<'_>, json: bool) -> Result<(u8, &'static str, Value), Error> {
    let Request {
        target,
        directory,
        from,
        failure,
    } = request;
    if let Some(path) = from {
        let saved = target.save_report(directory, path, failure)?;
        let status = if saved.created { "saved" } else { "duplicate" };
        if !json {
            println!(
                "{status} {}. Review private inputs before committing.",
                saved.id
            );
        }
        return Ok((0, status, json!(saved)));
    }
    let report = target.run(directory)?;
    let code = report.exit_code();
    let mode = if report.schedule_controlled {
        "controlled_path"
    } else {
        "input_only"
    };
    if !json {
        println!("engine={} replay_mode={mode}", report.engine);
        for case in &report.cases {
            println!("{} {}", case.outcome.as_str(), case.id);
        }
    }
    let mut value = json!(report);
    value["replay_mode"] = json!(mode);
    Ok((code, TestReport::status_for_code(code), value))
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let json = args.iter().any(|a| a == "--json");
    let request = parse(&args).ok_or_else(|| Error::Input(USAGE.into()));
    let (code, status, mut value, message) = match request.and_then(|r| execute(r, json)) {
        Ok((code, status, value)) => (code, status, value, format!("{status} (exit code {code})")),
        Err(error) => {
            let code = output::Failure::Verify(&error).code();
            let diagnostic = output::diagnostic(&error);
            let message = if json {
                diagnostic["message"]
                    .as_str()
                    .unwrap_or("corpus error")
                    .to_owned()
            } else {
                error.to_string()
            };
            (
                code,
                TestReport::status_for_code(code),
                json!({"error": diagnostic}),
                message,
            )
        }
    };
    if json {
        value["version"] = json!(env!("CARGO_PKG_VERSION"));
        value["verified"] = json!(false);
        value["status"] = json!(status);
        value["exit_code"] = json!(code);
        println!("{value}");
    }
    if code == 0 {
        Ok(())
    } else {
        Err((code, message))
    }
}
