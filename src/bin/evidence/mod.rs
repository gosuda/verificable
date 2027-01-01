//! Adapt one saved report at a time. Never run a tool, follow a reference,
//! read a path from JSON or merge results by function name.
mod campaigns;
mod check_report;
mod input;
mod inventory;
mod proof;
mod record;
mod testing;

use record::{Context, Record, Subject};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fmt::Write as _,
    io::{self, Write},
};

const HELP: &str =
    "cargo verificable evidence [--json] [--context FILE] [--include-private] [--] REPORT

Convert one saved JSON report from a file proof, test, check, inventory,
mutate or fault. Use - for stdin. The report limit is 16 MiB.
Output is always verificable.evidence.v1 JSON. No command or replay runs.

By default names and paths are hashed. Inputs, traces, raw messages and
tokens stay private. --include-private includes available failure inputs,
replay tokens and traces. Protect both the original and private output.
--context supplies public metadata bound to the report SHA-256 (64 KiB).
See examples/evidence/README.md for the schema and independent review tool.

Exit 0 means converted, 2 invalid input or usage, 3 output error.
Read report.exit_code and all records. Conversion never verifies a target.";

const INVALID: &str = "incomplete or inconsistent evidence report";
type Result<T> = std::result::Result<T, &'static str>;

fn check(condition: bool) -> Result<()> {
    condition.then_some(()).ok_or(INVALID)
}

fn string(value: &Value) -> Result<&str> {
    value.as_str().filter(|s| !s.is_empty()).ok_or(INVALID)
}

fn label(value: &Value, allowed: &[&'static str]) -> Result<&'static str> {
    let text = string(value)?;
    allowed.iter().copied().find(|&s| s == text).ok_or(INVALID)
}

fn integer(value: &Value) -> Result<u64> {
    value.as_u64().ok_or(INVALID)
}

fn list(value: &Value) -> Result<&[Value]> {
    value.as_array().map(Vec::as_slice).ok_or(INVALID)
}

fn digest(data: impl AsRef<[u8]>) -> String {
    let mut hash = String::with_capacity(64);
    for byte in Sha256::digest(data) {
        write!(hash, "{byte:02x}").expect("write to string");
    }
    hash
}

fn outcome(value: &Value, allowed: &[(u8, &'static str)]) -> Result<(u8, &'static str)> {
    allowed
        .iter()
        .copied()
        .find(|&(code, status)| value["exit_code"] == code && value["status"] == status)
        .ok_or(INVALID)
}

fn command(value: &Value) -> Result<&'static str> {
    match (value.get("schema"), value.get("command")) {
        (Some(schema), Some(name)) if schema == "verificable.check.v1" && name == "check" => {
            Ok("check")
        }
        (Some(schema), Some(name)) if schema == "verificable.mutate.v1" && name == "mutate" => {
            Ok("mutate")
        }
        (None, None) => {
            let formats = [
                ("proof", value.get("theorems").is_some()),
                ("test", value.get("seed").is_some()),
                ("fault", value.get("observations").is_some()),
                ("inventory", value["scope"] == "cargo-target"),
            ];
            let mut matching = formats.into_iter().filter(|(_, present)| *present);
            let (name, _) = matching.next().ok_or("unsupported evidence input")?;
            check(matching.next().is_none())?;
            Ok(name)
        }
        _ => Err("unsupported report command or schema version"),
    }
}

#[derive(Serialize)]
struct Report {
    command: &'static str,
    sha256: String,
    status: &'static str,
    exit_code: u8,
    record_count: usize,
    scope: Option<&'static str>,
    file_verified: Option<bool>,
    settings_sha256: Option<String>,
    incremental: Option<Value>,
}

fn incremental(value: &Value) -> Result<Option<Value>> {
    let Some(data) = value.get("incremental") else {
        return Ok(None);
    };
    check(data["schema"] == 1 && data["truncated"].is_boolean())?;
    let mode = label(&data["mode"], &["reuse", "refresh"])?;
    let mut summary = json!({"mode":mode, "truncated": data["truncated"]});
    for key in [
        "executed",
        "reused",
        "bypassed",
        "stored",
        "replayed_now",
        "reused_theorems",
    ] {
        summary[key] = integer(&data[key])?.into();
    }
    Ok(Some(summary))
}

#[derive(Serialize)]
struct Evidence {
    schema: &'static str,
    producer: Value,
    report: Report,
    context: Context,
    records: Vec<Record>,
}

// This digest distinguishes reported selectors. It does not fill gaps in
// source identity or establish the build settings of an uninstrumented run.
fn settings(report: &Value) -> Option<String> {
    let mut options = Value::Object(serde_json::Map::new());
    for name in [
        "scope",
        "strict",
        "excludes_debug",
        "check_calls",
        "edition",
        "seed",
        "seed_scope",
        "selection",
        "timeout_seconds",
        "cases",
        "limit",
        "max_failures",
        "build",
        "code_coverage",
    ] {
        if let Some(v) = report.get(name) {
            options[name] = if name == "code_coverage" {
                true.into()
            } else {
                v.clone()
            };
        }
    }
    if let Some(scope) = report["resume"].get("scope_sha256") {
        options["scope_sha256"] = scope.clone();
    }
    if report.get("max_failures").is_some() {
        let target = &report["targets"][0];
        if let Some(labels) = target["distribution"]["labels"].as_array() {
            options["labels"] = labels
                .iter()
                .map(|l| json!([l["label"], l["min_count"], l["min_fraction"]]))
                .collect();
        }
        if let Some(expression) = target["search"].get("expression") {
            options["target"] = expression.clone();
        }
    }
    if let Some(targets) = report["targets"].as_array() {
        let selectors: Vec<_> = targets
            .iter()
            .map(|target| {
                json!([
                    target["classes"],
                    target["max_length"],
                    target["generation"],
                    target["property"],
                    target["mode"],
                    target["requires"],
                    target["dst"]["seed"]
                ])
            })
            .collect();
        options["targets"] = Value::Array(selectors);
    }
    options.sort_all_objects();
    options
        .as_object()
        .filter(|o| !o.is_empty())
        .map(|_| digest(options.to_string()))
}

fn convert(bytes: &[u8], metadata: Option<Value>, private: bool) -> Result<Evidence> {
    let value = input::parse(bytes)?;
    let command = command(&value)?;
    let sha256 = digest(bytes);
    let standalone = matches!(command, "proof" | "test") && value["scope"] != "project";
    let mut context = Context::new(metadata, &sha256, standalone)?;
    if command != "fault" || value.get("version").is_some() {
        let version = string(&value["version"])?;
        let parsed = semver::Version::parse(version).map_err(|_| INVALID)?;
        check(parsed.pre.is_empty() && parsed.build.is_empty())?;
        context.tool("verificable", version)?;
    }
    let scope = match &value["scope"] {
        Value::Null => None,
        Value::Object(_) if command == "mutate" => Some("cargo"),
        v => Some(label(
            v,
            &[
                "file",
                "function",
                "partial",
                "project",
                "diff",
                "workspace",
                "cargo-target",
            ],
        )?),
    };
    let mut records = Vec::new();
    let (exit_code, status) = match command {
        "proof" => proof::adapt(&value, &context, &mut records)?,
        "test" => testing::adapt(&value, &context, private, &mut records)?,
        "check" => check_report::adapt(&value, &mut context, private, &mut records)?,
        "mutate" => campaigns::mutation(&value, "", &mut context, private, &mut records)?,
        "fault" => campaigns::fault(&value, "", &mut records)?,
        "inventory" => inventory::adapt(&value, &mut context, &mut records)?,
        _ => return Err(INVALID),
    };
    check(!records.is_empty())?;
    let report = Report {
        command,
        sha256,
        status,
        exit_code,
        record_count: records.len(),
        scope,
        file_verified: value["file_verified"].as_bool(),
        settings_sha256: settings(&value),
        incremental: incremental(&value)?,
    };
    Ok(Evidence {
        schema: "verificable.evidence.v1",
        producer: json!({"name":"verificable","version":env!("CARGO_PKG_VERSION"), "language":"rust"}),
        report,
        context,
        records,
    })
}

fn load(args: Vec<OsString>) -> Result<Evidence> {
    const USAGE: &str = "invalid arguments. See cargo verificable evidence --help";
    let mut args = args.into_iter();
    let (mut file, mut context, mut private, mut json) = (None, None, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if file.is_none() && args.len() == 1 => {
                file = args.next();
                break;
            }
            Some("--json") if !json => json = true,
            Some("--include-private") if !private => private = true,
            Some("--context") if context.is_none() => {
                context = Some(
                    args.next()
                        .filter(|v| !v.is_empty() && !v.as_encoded_bytes().starts_with(b"-"))
                        .ok_or(USAGE)?,
                );
            }
            _ if file.is_none() && (arg == "-" || !arg.as_encoded_bytes().starts_with(b"-")) => {
                file = Some(arg)
            }
            _ => return Err(USAGE),
        }
    }
    let file = file.ok_or(USAGE)?;
    let metadata = context
        .map(|path| input::parse(&input::read(&path, 64 * 1024)?))
        .transpose()?;
    convert(&input::read(&file, 16 * 1024 * 1024)?, metadata, private)
}

pub(crate) fn run(args: Vec<OsString>) -> std::result::Result<(), (u8, String)> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let failed = || (3, "cannot write evidence".to_owned());
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        writeln!(out, "{HELP}").map_err(|_| failed())?;
    } else {
        let evidence = load(args).map_err(|reason| (2, reason.to_owned()))?;
        serde_json::to_writer(&mut out, &evidence).map_err(|_| failed())?;
        writeln!(out).map_err(|_| failed())?;
    }
    out.flush().map_err(|_| failed())
}
