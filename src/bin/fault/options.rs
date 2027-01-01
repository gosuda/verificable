use super::Failure;
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, process::Command, time::Duration};

pub(super) const MAX_SECONDS: usize = 86_400;

pub(super) const HELP: &str = "\
cargo verificable fault [--list | --run] [--file PATH | --in-diff FILE]
    [--workspace | --package NAME] [--lib | --test NAME] [--resume FILE]
    [--limit N] [--timeout SECONDS]
    [--id ID] [--nth N] [--action fail|lose-response|partial-write] [--json]
    [--incremental | --fresh]

Preview candidate Result boundaries under src/ without running project code.
--file selects an exact project-relative Rust source path. --in-diff selects
sites with added lines in a Git patch. --package selects both definitions
and tests of one exact workspace member. --lib and --test limit tests only.
Run at the root of a trusted, locked Cargo project.

--run executes Cargo tests offline in temporary copies. Tests and build scripts
have the privileges of the caller. Real external side effects can repeat.
Use disposable fixtures. Copies do not isolate files outside the project.
Two clean runs and two observation runs must agree before injecting a fault.
--incremental reuses confirmed passes from complete campaigns. --fresh
repeats all checks and updates saved passes. Both rescan the current sites.
--workspace tries every supported fault on each observed successful call.
--limit caps sites and attempts separately (default 5, unlimited with
--workspace or --resume). A new budget applies to each continuation.
--run --resume FILE continues an interrupted or limited JSON run. Save
reports outside the project and repeat the same package, file, patch, test
and call filters. The locked workspace and test inventory must match.
Only a matching private checkpoint can save work. --fresh repeats it.
Remaining plans include interrupted attempts. Sites still awaiting
observation are listed separately because their call counts are unknown.
--timeout bounds the entire run in seconds (default 180). --nth is a
one-based call number across the serial Cargo run and requires --id.
Ordinary retries rediscover the call. Scheduling can change.
A test failure needs review. Passing tests do not establish recovery.

Exit 0 preview, 6 tested, 7 test failed, 8 incomplete or no observed fault,
2 invalid request, 3 tool or evidence error, 124 timeout. A confirmed
failure before timeout keeps exit 7 and reports incomplete work.";

#[derive(Clone, Debug, serde::Serialize)]
pub(super) struct Options {
    pub run: bool,
    pub file: Option<String>,
    // The result key binds the patch bytes. A runner's temporary file name
    // may change between CI jobs without changing the selection.
    #[serde(skip)]
    pub diff: Option<PathBuf>,
    pub limit: usize,
    pub timeout: Duration,
    pub id: Option<String>,
    pub nth: Option<usize>,
    pub action: Option<String>,
    pub package: Option<String>,
    pub workspace: bool,
    pub lib: bool,
    pub test: Option<String>,
    #[serde(skip)]
    pub resume: Option<PathBuf>,
}

fn invalid(message: impl Into<String>) -> Failure {
    (2, message.into())
}

fn number(text: &str, max: usize) -> Result<usize, Failure> {
    text.parse::<usize>()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| invalid(format!("expected a number from 1 through {max}")))
}

impl Options {
    pub fn parse(args: Vec<OsString>) -> Result<Self, Failure> {
        let mut args = args.into_iter();
        let mut flags = BTreeMap::new();
        while let Some(key) = args.next() {
            let key = key.into_string().map_err(|_| invalid(HELP))?;
            let value = match key.as_str() {
                "--list" | "--run" | "--json" | "--lib" | "--workspace" => String::new(),
                "--file" | "--in-diff" | "--limit" | "--timeout" | "--id" | "--nth"
                | "--action" | "--package" | "--test" | "--resume" => args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .filter(|v| !v.is_empty() && !v.starts_with('-'))
                    .ok_or_else(|| invalid(format!("missing value for {key}")))?,
                _ => return Err(invalid(HELP)),
            };
            if flags.insert(key, value).is_some() {
                return Err(invalid("duplicate fault option"));
            }
        }
        let run = flags.contains_key("--run");
        let lib = flags.contains_key("--lib");
        let workspace = flags.contains_key("--workspace");
        let resume = flags.remove("--resume").map(Into::into);
        if (run && flags.contains_key("--list"))
            || (workspace && flags.contains_key("--package"))
            || (resume.is_some() && !run)
            || (lib && flags.contains_key("--test"))
            || (flags.contains_key("--file") && flags.contains_key("--in-diff"))
        {
            return Err(invalid(HELP));
        }
        let id = flags.remove("--id");
        if id.as_ref().is_some_and(|s| {
            s.len() != 64 || !s.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
        }) {
            return Err(invalid("--id requires a site ID from fault --list"));
        }
        let nth = flags
            .remove("--nth")
            .map(|v| number(&v, usize::MAX))
            .transpose()?;
        let action = flags.remove("--action");
        if nth.is_some() && id.is_none() || !run && (nth.is_some() || action.is_some()) {
            return Err(invalid("--nth needs --run and --id. --action needs --run"));
        }
        if !matches!(
            action.as_deref(),
            None | Some("fail" | "lose-response" | "partial-write")
        ) {
            return Err(invalid("expected fail, lose-response or partial-write"));
        }
        let limit = match flags.remove("--limit") {
            Some(value) => number(&value, usize::MAX)?,
            None if workspace || resume.is_some() => usize::MAX,
            None => 5,
        };
        let timeout = number(
            &flags.remove("--timeout").unwrap_or_else(|| "180".into()),
            MAX_SECONDS,
        )?;
        Ok(Self {
            run,
            file: flags.remove("--file"),
            diff: flags.remove("--in-diff").map(Into::into),
            limit,
            timeout: Duration::from_secs(timeout as u64),
            id,
            nth,
            action,
            package: flags.remove("--package"),
            workspace,
            resume,
            lib,
            test: flags.remove("--test"),
        })
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.args([
            "test",
            "--locked",
            "--offline",
            "--color",
            "never",
            "--message-format=json",
            "--no-fail-fast",
        ]);
        if let Some(name) = &self.package {
            command.args(["--package", name]);
        } else {
            command.arg("--workspace");
        }
        if self.lib {
            command.arg("--lib");
        } else if let Some(name) = &self.test {
            command.args(["--test", name]);
        } else {
            command.arg("--tests");
        }
        command.args([
            "--",
            "--test-threads=1",
            "--color",
            "never",
            "--format",
            "pretty",
        ]);
        command
    }
}
