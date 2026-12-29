//! One project result, with a separate inventory for each source file.
use super::output;
use serde_json::{Value, json};
use std::path::Path;
use verificable::{
    Error,
    testing::{Status, TestReport, Tester},
};

const PRIORITY: [u8; 8] = [124, 3, 2, 7, 1, 8, 6, 0];

#[derive(Default)]
struct Summary {
    files: usize,
    tested: usize,
    proved: usize,
    failed: usize,
    unsupported: usize,
    other: usize,
    candidates: usize,
    code: u8,
}

impl Summary {
    fn record(&mut self, report: &TestReport) -> Option<u8> {
        self.files += 1;
        if report.targets.is_empty() && report.error.is_none() {
            return None;
        }
        for target in &report.targets {
            self.candidates += usize::from(target.status != Status::Unsupported);
            match target.status {
                Status::Tested => self.tested += 1,
                Status::Verified => self.proved += 1,
                Status::Failed => self.failed += 1,
                Status::Unsupported => self.unsupported += 1,
                _ => self.other += 1,
            }
        }
        // A file with only unsupported items leaves the project incomplete.
        // Only the whole project can lack a candidate.
        let code = match report.exit_code() {
            2 if report.error.is_none() => 8,
            code => code,
        };
        let priority = |code| PRIORITY.iter().position(|&c| c == code);
        if priority(code) < priority(self.code) {
            self.code = code;
        }
        Some(code)
    }
}

fn path_text(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

fn replay_path(path: &str) -> String {
    if path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/_-.+:".contains(&b))
    {
        path.into()
    } else if cfg!(windows) {
        format!("'{}'", path.replace('\'', "''"))
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

fn input_diagnostic(error: &Error) -> Value {
    let mut value = output::diagnostic(error);
    if let Error::Input(reason) = error {
        value["message"] = json!(reason);
    }
    value
}

fn file_json(path: &str, report: &TestReport, code: Option<u8>) -> Value {
    let mut value = report.json();
    value["path"] = json!(path);
    value["status"] = json!(code.map_or("empty", TestReport::status_for_code));
    value["exit_code"] = json!(code);
    if let Some(error) = &report.error {
        value["error"] = if report.targets.is_empty() {
            input_diagnostic(error)
        } else {
            output::diagnostic(error)
        };
    }
    value
}

fn print_file(path: &str, report: &TestReport) {
    println!("file {path}");
    if report.targets.is_empty() {
        match &report.error {
            Some(error) => println!("edition={} {error}", report.edition),
            None => println!("edition={} no functions", report.edition),
        }
    } else {
        print!("{}", report.text_with_edition(&replay_path(path), true));
        if let Some(error) = &report.error {
            eprintln!("verificable: {path}: {error}");
        }
    }
}

pub(super) fn run(
    tester: &Tester,
    dst: super::Options,
    json: bool,
    file_option: Option<&str>,
) -> Result<(), (u8, String)> {
    let mut total = Summary::default();
    let mut files = Vec::new();
    let replay = dst.replay.is_some();
    let implicit_seed = dst.seed.is_none();
    let mut seed = tester.seed;
    let mut per_scenario = false;
    let check = || {
        if let Some(flag) = file_option {
            return Err(Error::Input(format!("{flag} requires a file")));
        }
        for (path, report) in tester.project_checks(Path::new("."), dst)? {
            let path = path_text(&path);
            let code = total.record(&report);
            if json {
                if replay {
                    // A DST replay selects one package, file and concrete case.
                    seed = report.seed;
                } else if implicit_seed {
                    per_scenario |= report.targets.iter().any(|t| t.dst.is_some());
                }
                files.push(file_json(&path, &report, code));
            } else {
                print_file(&path, &report);
            }
        }
        if total.candidates == 0 && matches!(total.code, 0 | 8) {
            return Err(Error::Input(
                "no functions to test or prove in this project".into(),
            ));
        }
        Ok(())
    };
    let error = check().err();
    let code = error
        .as_ref()
        .map_or(total.code, |e| output::Failure::Verify(e).code());
    let result = TestReport::status_for_code(code);
    if json {
        let mut value = json!({
            "scope": "project", "version": env!("CARGO_PKG_VERSION"), "seed": seed,
            "status": result, "exit_code": code, "verified": code == 0,
            "error": error.as_ref().map(input_diagnostic), "files": files,
        });
        if per_scenario {
            value["seed_scope"] = json!("default");
        }
        println!("{value}");
    } else {
        println!(
            "scope=project files={} proved={} tested={} failed={} unsupported={} other={}: {result} (exit code {code})",
            total.files, total.proved, total.tested, total.failed, total.unsupported, total.other
        );
    }
    match (code, error) {
        (0, _) => Ok(()),
        (_, Some(error)) => Err((code, error.to_string())),
        _ => Err((code, format!("{result} (exit code {code})"))),
    }
}
