//! Run only at the CLI boundary. A registered Cargo test must never start a
//! campaign that will run the same test again.
mod options;
mod report;

use crate::{
    fault,
    mutate::{self, cargo, sandbox::process},
};
use options::Options;
use report::Methods;
use serde_json::{Value, json};
use std::{env, ffi::OsString, path::Path, time::Instant};
use verificable::{
    Verifier, incremental,
    testing::{Tester, dst},
};

fn baseline(root: &Path, deadline: Instant, json: bool) -> Value {
    let mut command = mutate::baseline(root.join("Cargo.lock").is_file());
    if let Err(error) = verificable::Workspace::campaign_environment(&mut command) {
        return json!({"status":"tool_error", "exit_code":3, "reason":error.to_string()});
    }
    // The baseline uses the caller's checkout. Copied trials have their own
    // output directories and always disable nested result reuse.
    for key in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
        "VERIFICABLE_INCREMENTAL_DIR",
        "VERIFICABLE_CACHE_EPOCH",
    ] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .current_dir(root)
        .env_remove("RUST_TEST_NOCAPTURE")
        .env("VERIFICABLE_CHECK_ACTIVE", "1");
    let mut mode = json!({});
    incremental::annotate(&mut mode);
    match mode["incremental"]["mode"].as_str() {
        Some("refresh") => command.env("VERIFICABLE_INCREMENTAL", "fresh"),
        Some(_) => command.env("VERIFICABLE_INCREMENTAL", "on"),
        None => command.env("VERIFICABLE_INCREMENTAL", "off"),
    };
    let run = match process::run(command, deadline.saturating_duration_since(Instant::now())) {
        Err(_) => {
            return json!({"status":"tool_error", "exit_code":3, "reason":"cannot start cargo test"});
        }
        Ok(run) => run,
    };
    match cargo::from_run(run) {
        cargo::Trial::Tests(suites) => {
            let tests: usize = suites.iter().map(cargo::Suite::ran).sum();
            let ignored: usize = suites.iter().map(|s| s.inventory().1.len()).sum();
            let failed: Vec<_> = suites
                .iter()
                .enumerate()
                .flat_map(|(i, s)| {
                    s.failures()
                        .iter()
                        .map(move |name| format!("suite {}: {name}", i + 1))
                })
                .collect();
            let (status, code) = if failed.is_empty() {
                ("passed", 0)
            } else {
                ("failed", 7)
            };
            json!({"status":status, "exit_code":code, "tests":tests, "ignored":ignored, "failed_tests":failed})
        }
        cargo::Trial::Timeout => {
            json!({"status":"timeout", "exit_code":124, "reason":"time limit during cargo test"})
        }
        cargo::Trial::BuildFailed(error) => {
            if !json {
                error.print_stderr();
            }
            json!({"status":"tool_error", "exit_code":3, "cause":error.cause, "reason":error.message()})
        }
        cargo::Trial::Unviable => {
            json!({"status":"tool_error", "exit_code":3, "reason":"could not compile the original project"})
        }
        cargo::Trial::Error(_) => {
            json!({"status":"tool_error", "exit_code":3, "reason":"could not confirm the Cargo test result"})
        }
    }
}

fn run_methods(root: &Path, opts: &Options, start: Instant, methods: &mut Methods) {
    let deadline = start + opts.timeout;
    let mut tester = Tester {
        prove: true,
        verifier: Verifier {
            timeout: opts.timeout,
            ..Verifier::default()
        },
        ..Tester::default()
    };
    if let Some(count) = opts.cases {
        tester.cases = count;
    }
    if let Some(seed) = opts.seed {
        tester.seed = seed;
    }
    let options = dst::Options {
        seed: opts.seed,
        cases: opts.cases,
        replay: None,
    };
    let mut bad_patch = false;
    let mut pending = opts.changed_sources();
    if let Err(error) = tester.check_workspace(
        root,
        start,
        options,
        |path, text| {
            opts.select(path, text, &mut pending)
                .inspect_err(|_| bad_patch = true)
        },
        |kind, path, report, elapsed| methods.record(kind, path, report, elapsed),
    ) {
        methods.discovery_error(&error);
        if bad_patch {
            for method in [&mut methods.fault, &mut methods.mutation] {
                method.note(2, "patch does not match current source");
            }
            return;
        }
    } else {
        for path in pending {
            methods.unvisited(path);
        }
    }
    for (is_fault, method) in [(true, &mut methods.fault), (false, &mut methods.mutation)] {
        let start = Instant::now();
        if start >= deadline {
            method.note(124, "no time left in the shared budget");
            continue;
        }
        let mut args = opts.campaign();
        let outcome = if is_fault {
            args.push("--run".into());
            fault::for_check(args, deadline)
        } else {
            mutate::for_check(args, deadline)
        };
        method.campaign(is_fault, outcome, start.elapsed());
    }
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{}", options::HELP);
        return Ok(());
    }
    let start = Instant::now();
    let json = args.iter().any(|a| a == "--json");
    let input = |reason: &'static str| {
        if json {
            println!(
                "{}",
                json!({"schema":"verificable.check.v1", "version":env!("CARGO_PKG_VERSION"),
                "command":"check", "exit_code":2, "status":"input_error", "error":reason,
                "verified":false, "file_verified":false})
            );
        }
        (2, format!("{reason}\n{}", options::HELP))
    };
    if env::var_os("VERIFICABLE_CHECK_ACTIVE").is_some() {
        return Err(input("check cannot run recursively from a Cargo test"));
    }
    let root = env::current_dir().map_err(|_| input("cannot read the working directory"))?;
    if !root.join("Cargo.toml").is_file() {
        return Err(input("run check at a trusted Cargo workspace root"));
    }
    let opts = Options::parse(args).map_err(input)?;
    let deadline = start + opts.timeout;
    incremental::limit_probes(deadline);
    let mut methods = Methods::default();
    let began = Instant::now();
    let mut cargo = baseline(&root, deadline, opts.json);
    cargo["elapsed_ms"] = json!(began.elapsed().as_millis());
    if cargo["exit_code"] != 0 {
        methods.skip_all(8, "cargo test did not pass");
    } else if Instant::now() >= deadline {
        methods.skip_all(124, "no time left in the shared budget");
    } else {
        run_methods(&root, &opts, start, &mut methods);
    }
    let code = methods.print(&opts, cargo, start.elapsed());
    if code == 0 {
        Ok(())
    } else {
        Err((
            code,
            format!(
                "check {}",
                verificable::testing::TestReport::status_for_code(code)
            ),
        ))
    }
}
