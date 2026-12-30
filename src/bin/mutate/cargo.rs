//! Preserve evidence from libtest separately from compiler and tool failures.
use super::{options::Options, sandbox::Work};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Trial {
    Tests {
        names: Vec<String>,
        failed: Vec<String>,
    },
    Unviable,
    Timeout,
    Error(String),
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Outcome {
    pub status: &'static str,
    pub reason: String,
    pub tests: usize,
    pub failed_tests: Vec<String>,
}

impl Outcome {
    pub fn new(status: &'static str, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
            tests: 0,
            failed_tests: Vec::new(),
        }
    }
}

pub(super) fn run(work: &Work, options: &Options) -> Trial {
    let mut command = options.cargo_test(work.root().join("Cargo.lock").is_file());
    command.env_remove("RUST_TEST_NOCAPTURE");
    match work.run(command, options.timeout) {
        Err(message) => Trial::Error(message),
        Ok(run) if run.timed_out => Trial::Timeout,
        Ok(run) if run.truncated => Trial::Error("Cargo output exceeded the capture limit".into()),
        Ok(run) => parse(run.code, &run.stdout),
    }
}

#[derive(Default)]
struct Suite {
    names: Vec<String>,
    failed: Vec<String>,
    in_tests: bool,
    running: Option<usize>,
    passed: usize,
    failures: usize,
}

impl Suite {
    fn line(&mut self, line: &str) -> Option<()> {
        if let Some(rest) = line.strip_prefix("running ")
            && let Some((n, "test" | "tests")) = rest.split_once(' ')
            && let Ok(n) = n.parse::<usize>()
        {
            if self.running.replace(n).is_some() {
                return None;
            }
            self.in_tests = true;
        } else if let Some(rest) = line.strip_prefix("test result: ") {
            let mut fields = rest.split_whitespace();
            let outcome = fields.next()?;
            let passed = fields.next()?.parse::<usize>().ok()?;
            if fields.next()? != "passed;" {
                return None;
            }
            let failed = fields.next()?.parse::<usize>().ok()?;
            if fields.next()? != "failed;" || outcome != if failed == 0 { "ok." } else { "FAILED." }
            {
                return None;
            }
            let ignored = fields.next()?.parse::<usize>().ok()?;
            self.passed = self.passed.checked_add(passed)?;
            self.failures = self.failures.checked_add(failed)?;
            if fields.next()? != "ignored;"
                || self.running.take()? != passed.checked_add(failed)?.checked_add(ignored)?
                || self.names.len() != self.passed.checked_add(self.failures)?
                || self.failed.len() != self.failures
            {
                return None;
            }
            self.in_tests = false;
        } else if self.in_tests && line == "failures:" {
            self.in_tests = false;
        } else if self.in_tests
            && let Some((name, result)) = line
                .strip_prefix("test ")
                .and_then(|s| s.rsplit_once(" ... "))
        {
            if result == "FAILED" {
                self.failed.push(name.to_owned());
            } else if result != "ok" {
                return Some(());
            }
            self.names.push(name.to_owned());
        }
        Some(())
    }
}

fn parse(code: Option<i32>, stdout: &[u8]) -> Trial {
    let Ok(text) = std::str::from_utf8(stdout) else {
        return Trial::Error("Cargo output is not valid UTF-8".into());
    };
    let mut compiled = None;
    let mut rust_error = false;
    let mut suite = Suite::default();
    for line in text.lines() {
        // Cargo emits JSON through build-finished. Records from a test's
        // captured output cannot change the result of compilation.
        if compiled.is_none() {
            if let Ok(event) = serde_json::from_str::<Value>(line) {
                match event["reason"].as_str() {
                    Some("compiler-message") if event["message"]["level"] == "error" => {
                        rust_error |= event["message"]["spans"]
                            .as_array()
                            .is_some_and(|spans| spans.iter().any(|s| s["is_primary"] == true));
                    }
                    Some("build-finished") => compiled = event["success"].as_bool(),
                    _ => {}
                }
            }
        } else if suite.line(line).is_none() {
            return Trial::Error("unrecognized libtest result".into());
        }
    }
    if compiled == Some(false) && code == Some(101) && rust_error {
        return Trial::Unviable;
    }
    if compiled != Some(true) {
        return Trial::Error("Cargo did not complete the build. Check offline dependencies, Cargo.lock and the selected targets".into());
    }
    if suite.running.is_some() || code != Some(if suite.failures == 0 { 0 } else { 101 }) {
        return Trial::Error("incomplete or inconsistent Cargo test results".into());
    }
    suite.names.sort();
    suite.failed.sort();
    Trial::Tests {
        names: suite.names,
        failed: suite.failed,
    }
}

impl Trial {
    pub fn conclusive(&self) -> bool {
        matches!(self, Self::Tests { .. })
    }

    pub fn classify(&self, repeat: Option<&Self>, original: Option<&Self>) -> Outcome {
        for trial in std::iter::once(self).chain(repeat) {
            match trial {
                Self::Timeout => return Outcome::new("timeout", "Cargo exceeded the time limit"),
                Self::Error(reason) => return Outcome::new("error", reason),
                _ => {}
            }
        }
        let Self::Tests { names, failed } = self else {
            return Outcome::new("unviable", "the Rust source did not compile");
        };
        if repeat != Some(self) {
            return Outcome::new("unstable", "the two Cargo runs disagree");
        }
        if let Some(Self::Tests {
            names: baseline, ..
        }) = original
            && baseline != names
        {
            return Outcome::new("unstable", "Cargo ran a different set of tests");
        }
        if names.is_empty() {
            return Outcome::new("empty", "no non-ignored Cargo tests ran");
        }
        let (status, reason) = match (original.is_some(), failed.is_empty()) {
            (false, true) => ("passed", "the same Cargo tests passed twice"),
            (false, false) => ("failed", "the original project failed before mutation"),
            (true, true) => (
                "missed",
                "the same Cargo tests passed with this change twice",
            ),
            (true, false) => (
                "caught",
                "the same Cargo tests failed with this change twice",
            ),
        };
        Outcome {
            status,
            reason: reason.into(),
            tests: names.len(),
            failed_tests: failed.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OK: &str = "{\"reason\":\"build-finished\",\"success\":true}\nrunning 1 test\ntest cap ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n";
    const FAIL: &str = "{\"reason\":\"build-finished\",\"success\":true}\nrunning 1 test\ntest cap ... FAILED\nfailures:\ntest fake ... ok\ntest result: FAILED. 0 passed; 1 failed; 0 ignored;\n";

    #[test]
    fn only_a_repeatable_test_failure_with_stable_coverage_counts() {
        let pass = parse(Some(0), OK.as_bytes());
        let fail = parse(Some(101), FAIL.as_bytes());
        let check = |a: &Trial, b: &Trial| a.classify(Some(b), Some(&pass)).status;
        assert_eq!(pass.classify(Some(&pass), None).status, "passed");
        assert_eq!(fail.classify(Some(&fail), None).status, "failed");
        assert_eq!(check(&fail, &fail), "caught");
        assert_eq!(check(&pass, &pass), "missed");
        assert_eq!(check(&fail, &pass), "unstable");
        assert_eq!(check(&fail, &Trial::Timeout), "timeout");
        let changed = parse(Some(101), FAIL.replace("cap", "other").as_bytes());
        assert_eq!(check(&changed, &changed), "unstable");
        let none = parse(Some(0), b"{\"reason\":\"build-finished\",\"success\":true}\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored;");
        assert_eq!(none.classify(Some(&none), None).status, "empty");
    }

    #[test]
    fn infrastructure_failures_cannot_kill_a_mutant() {
        let rust = b"{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"spans\":[{\"is_primary\":true}]}}\n{\"reason\":\"build-finished\",\"success\":false}\n";
        assert_eq!(parse(Some(101), rust), Trial::Unviable);
        for run in [
            parse(None, FAIL.as_bytes()),
            parse(Some(101), b""),
            parse(Some(0), FAIL.as_bytes()),
            parse(Some(101), OK.as_bytes()),
            parse(Some(0), OK.replace("1 passed", "2 passed").as_bytes()),
            parse(
                Some(0),
                OK.replace("running 1 test", "running 2 tests").as_bytes(),
            ),
            parse(
                Some(101),
                format!("{FAIL}running 1 test\nfailures:\n").as_bytes(),
            ),
            parse(
                Some(101),
                format!("{FAIL}running 1 test\n{FAIL}").as_bytes(),
            ),
            parse(
                Some(101),
                b"{\"reason\":\"build-finished\",\"success\":false}",
            ),
        ] {
            assert!(matches!(run, Trial::Error(_)));
        }
    }
}
