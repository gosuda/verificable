//! Count outcomes in their own units. Preserve each command's evidence
//! even if a later command times out or finds another kind of problem.
use super::options::Options;
use crate::output;
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use verificable::{
    Error,
    testing::{Status, TestReport, WorkspaceMethod},
};

const PRIORITY: [u8; 8] = [7, 124, 3, 2, 1, 8, 6, 0];
const NAMES: [&str; 5] = ["proof", "property", "simulation", "fault", "mutation"];

fn combine(codes: impl IntoIterator<Item = u8>) -> u8 {
    let mut code = 0;
    let rank = |value| PRIORITY.iter().position(|c| *c == value).unwrap();
    for other in codes {
        let other = if PRIORITY.contains(&other) { other } else { 3 };
        if rank(other) < rank(code) {
            code = other;
        }
    }
    code
}

#[derive(Default, Serialize)]
pub(super) struct Method {
    status: &'static str,
    exit_code: u8,
    elapsed_ms: u128,
    passed: usize,
    failed: usize,
    incomplete: usize,
    skipped: usize,
    timed_out: bool,
    reasons: Vec<&'static str>,
    evidence: Vec<Value>,
}

impl Method {
    fn reason(&mut self, reason: &'static str) {
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }

    pub fn note(&mut self, code: u8, reason: &'static str) {
        self.exit_code = combine([self.exit_code, code]);
        self.timed_out |= code == 124;
        self.reason(reason);
    }

    fn record(
        &mut self,
        kind: WorkspaceMethod,
        path: &Path,
        report: TestReport,
        elapsed: Duration,
    ) {
        self.elapsed_ms += elapsed.as_millis();
        let mut row = report.json();
        row["path"] = json!(
            path.to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        );
        row["elapsed_ms"] = json!(elapsed.as_millis());
        let mut missing = false;
        if let Some(error) = &report.error {
            row["error"] = output::diagnostic(error);
            missing = kind == WorkspaceMethod::Proof && matches!(error, Error::Launch { .. });
            if missing {
                self.note(8, "proof tools unavailable. Run cargo verificable doctor");
            } else if let Error::OpenGoals { .. } = error {
                row["open_obligations"] = json!(error.open_obligations());
                self.note(1, "Lean left a goal open");
            } else {
                self.note(
                    output::Failure::Verify(error).code(),
                    "could not complete the file or scenario",
                );
            }
        }
        if report.targets.is_empty() {
            self.incomplete += 1;
            self.note(8, "no targets in the reported suite");
        }
        for target in &report.targets {
            // A native counterexample can be fully reproduced before the
            // follow-up Miri run hits the shared deadline. Preserve both.
            if target.status == Status::TimedOut
                && target
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.reproduced)
            {
                self.failed += 1;
                self.note(7, "counterexample in the test report");
                self.note(124, "time limit");
                continue;
            }
            match target.status {
                Status::Verified if kind == WorkspaceMethod::Proof => self.passed += 1,
                Status::Tested if kind != WorkspaceMethod::Proof => self.passed += 1,
                Status::Failed => {
                    self.failed += 1;
                    self.note(7, "counterexample in the test report");
                }
                Status::Unsupported => {
                    self.skipped += 1;
                    self.note(8, "unsupported target");
                }
                Status::ProofRequired if missing || report.error.is_none() => {
                    self.skipped += 1;
                    self.note(
                        8,
                        "proof unavailable. See the target reason or run cargo verificable doctor",
                    );
                }
                Status::OpenGoals => {
                    self.incomplete += 1;
                    self.note(1, "Lean left a goal open");
                }
                Status::TimedOut => {
                    self.incomplete += 1;
                    self.note(124, "time limit");
                }
                _ => {
                    self.incomplete += 1;
                    self.note(8, "required evidence missing");
                }
            }
        }
        self.evidence.push(row);
    }

    pub fn campaign(
        &mut self,
        fault: bool,
        result: Result<Value, (u8, String)>,
        elapsed: Duration,
    ) {
        self.elapsed_ms = elapsed.as_millis();
        let mut row = match result {
            Ok(row) => row,
            Err((code, _)) => {
                self.incomplete += 1;
                self.note(code, "campaign could not produce a report");
                return;
            }
        };
        // Nested annotations would include earlier methods in this process.
        // Emit the shared incremental counters once in the outer report.
        if let Some(map) = row.as_object_mut() {
            map.remove("incremental");
        }
        let summary = &row["summary"];
        let count = |key: &str| summary[key].as_u64().unwrap_or(0) as usize;
        let code = row["exit_code"]
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(3);
        self.exit_code = code;
        self.timed_out = code == 124 || row["timed_out"] == true;
        if fault {
            self.passed = count("passed");
            self.failed = count("failed");
            self.incomplete = count("incomplete");
            self.skipped = count("held") + count("remaining") + count("unobserved");
            if count("held") > 0 {
                self.reason("unsupported fault sites");
            }
            if count("not_reached") > 0 {
                self.reason("site not reached by Cargo tests");
            }
            if count("remaining") + count("unobserved") > 0 {
                self.reason("pending sites or attempts. See the campaign limit and notes");
            }
        } else {
            self.passed = count("caught");
            self.failed = count("missed");
            self.incomplete =
                count("unviable") + count("error") + count("unstable") + count("timeout");
            self.skipped = count("not_run") + count("skipped") + count("outside_selection");
            if count("skipped") > 0 {
                self.reason("unsupported edits");
            }
            if count("outside_selection") > 0 {
                self.reason("mutation limit");
            }
            if count("not_run") > 0 {
                self.reason("edits not run. See the baseline and timeout");
            }
            if self.failed > 0 {
                self.reason("tests missed an edit");
            }
        }
        if self.timed_out {
            self.note(124, "time limit");
        }
        if self.incomplete > 0 {
            self.reason("incomplete campaign. See the individual outcomes");
        }
        if matches!(code, 2 | 3) {
            self.reason("campaign input or tool error");
            self.incomplete = self.incomplete.max(1);
        }
        self.evidence.push(row);
    }

    fn finish(&mut self, name: &str) {
        if self.passed + self.failed + self.incomplete + self.skipped == 0
            && self.reasons.is_empty()
        {
            self.note(8, "no eligible targets in scope");
        }
        if self.failed > 0 {
            self.exit_code = 7;
        }
        if self.incomplete + self.skipped > 0 {
            self.exit_code = combine([self.exit_code, 8]);
        }
        if self.exit_code == 0 && name != "proof" && name != "mutation" {
            self.exit_code = 6;
        }
        self.status = match self.exit_code {
            0 if name == "mutation" => "caught",
            8 if self.passed + self.failed + self.incomplete == 0 => "skipped",
            code => TestReport::status_for_code(code),
        };
        if self.exit_code == 8 && self.reasons.is_empty() {
            self.reason("incomplete campaign");
        }
    }
}

#[derive(Default, Serialize)]
pub(super) struct Methods {
    proof: Method,
    property: Method,
    simulation: Method,
    pub fault: Method,
    pub mutation: Method,
}

impl Methods {
    // A changed file behind cfg or another unresolved declaration is not
    // necessarily a Cargo root. Never read a path supplied by the patch.
    pub fn unvisited(&mut self, path: &str) {
        const WHY: &str = "changed Rust source outside project discovery";
        for method in [&mut self.proof, &mut self.property] {
            method.skipped += 1;
            method.note(8, WHY);
            method.evidence.push(json!({
                "path": path, "status": "skipped", "reason": WHY, "elapsed_ms": 0
            }));
        }
    }

    fn all(&mut self) -> [&mut Method; 5] {
        [
            &mut self.proof,
            &mut self.property,
            &mut self.simulation,
            &mut self.fault,
            &mut self.mutation,
        ]
    }

    pub fn record(
        &mut self,
        kind: WorkspaceMethod,
        path: &Path,
        report: TestReport,
        time: Duration,
    ) {
        let method = match kind {
            WorkspaceMethod::Proof => &mut self.proof,
            WorkspaceMethod::Property => &mut self.property,
            WorkspaceMethod::Simulation => &mut self.simulation,
        };
        method.record(kind, path, report, time);
    }

    pub fn skip_all(&mut self, code: u8, reason: &'static str) {
        for method in self.all() {
            method.note(code, reason);
        }
    }

    pub fn discovery_error(&mut self, error: &Error) {
        for method in self.all().into_iter().take(3) {
            method.note(
                output::Failure::Verify(error).code(),
                "workspace discovery or patch validation failed",
            );
            method.incomplete += 1;
            method
                .evidence
                .push(json!({"error": output::diagnostic(error)}));
        }
    }

    pub fn print(mut self, opts: &Options, cargo: Value, elapsed: Duration) -> u8 {
        let baseline_code = cargo["exit_code"].as_u64().unwrap_or(3) as u8;
        let mut timed_out = elapsed >= opts.timeout || baseline_code == 124;
        let mut code = baseline_code;
        for (method, name) in self.all().into_iter().zip(NAMES) {
            method.finish(name);
            code = combine([code, method.exit_code]);
            timed_out |= method.timed_out;
        }
        if timed_out {
            code = combine([code, 124]);
        }
        let status = TestReport::status_for_code(code);
        if opts.json {
            let mut report = json!({
                "schema": "verificable.check.v1", "version": env!("CARGO_PKG_VERSION"),
                "command": "check", "scope": opts.scope(), "status": status, "exit_code": code,
                "timeout_seconds": opts.timeout.as_secs(), "elapsed_ms": elapsed.as_millis(),
                "limit": opts.limit, "cases": opts.cases, "seed": opts.seed,
                "timed_out": timed_out, "verified": false, "file_verified": false,
                "cargo": cargo, "methods": self,
            });
            verificable::incremental::annotate(&mut report);
            println!("{report}");
        } else {
            println!(
                "cargo test {} ({} ms)",
                cargo["status"].as_str().unwrap_or("error"),
                cargo["elapsed_ms"]
            );
            if let Some(names) = cargo["failed_tests"].as_array() {
                for name in names {
                    println!("  failed {}", name.as_str().unwrap_or_default());
                }
            }
            if let Some(reason) = cargo["reason"].as_str() {
                println!("  {reason}");
            }
            for (m, name) in self.all().into_iter().zip(NAMES) {
                println!(
                    "{name:<10} {}  passed={} failed={} incomplete={} skipped={} ({} ms)",
                    m.status, m.passed, m.failed, m.incomplete, m.skipped, m.elapsed_ms
                );
                for reason in &m.reasons {
                    println!("  {reason}");
                }
            }
            println!(
                "check {status} ({} ms). Use --json for per-target evidence.",
                elapsed.as_millis()
            );
        }
        code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_miri_timeout_preserves_an_already_reproduced_native_failure() {
        use verificable::testing::{Failure, Kind, Method as TestMethod, Tester};
        for reproduced in [true, false] {
            let mut report = Tester::default()
                .plan("pub unsafe fn inc(n:i8)->i8{n+1}", None)
                .unwrap();
            report.error = Some(Error::Timeout("miri"));
            let target = &mut report.targets[0];
            target.status = Status::TimedOut;
            target.failure = Some(Failure {
                kind: Kind::FunctionPanicked,
                method: TestMethod::Pbt,
                message: "attempt to add with overflow".into(),
                input: vec![("n".into(), "127".into())],
                result: None,
                order: Vec::new(),
                replay: "v1-fe01".into(),
                shrunk: false,
                reproduced,
            });
            let mut method = Method::default();
            method.record(
                WorkspaceMethod::Property,
                Path::new("src/lib.rs"),
                report,
                Duration::from_secs(1),
            );
            method.finish("property");
            assert!(method.timed_out);
            assert_eq!(method.evidence[0]["exit_code"], 124);
            assert_eq!(method.exit_code, if reproduced { 7 } else { 124 });
            assert_eq!(
                (method.failed, method.incomplete),
                if reproduced { (1, 0) } else { (0, 1) }
            );
        }
    }

    #[test]
    fn a_later_timeout_cannot_erase_a_counterexample_or_a_missed_edit() {
        for code in PRIORITY {
            assert_eq!(combine([code, 7, 124]), 7);
            assert_eq!(combine([124, 7, code]), 7);
        }
        assert_eq!(combine([8, 6, 0]), 8);
        assert_eq!(combine([6, 0]), 6);
        assert_eq!(combine([1, 124, 3]), 124);
        assert_eq!(combine([255, 0]), 3);
        let mut method = Method::default();
        method.campaign(
            false,
            Ok(json!({"exit_code":124,"summary":{"missed":1,"timeout":1,"not_run":2}})),
            Duration::from_secs(1),
        );
        method.finish("mutation");
        assert_eq!((method.exit_code, method.timed_out), (7, true));
        assert_eq!(
            (method.failed, method.incomplete, method.skipped),
            (1, 1, 2)
        );
    }
}
