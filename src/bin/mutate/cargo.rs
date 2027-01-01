//! Preserve evidence from libtest separately from compiler and tool failures.
mod diagnostic;

use super::{options::Options, sandbox::Work};
pub(crate) use diagnostic::{BuildFailure, Cause};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Trial {
    Tests(Vec<Suite>),
    Unviable,
    Timeout,
    BuildFailed(BuildFailure),
    Error(String),
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Outcome {
    pub status: &'static str,
    pub reason: String,
    pub tests: usize,
    pub failed_tests: Vec<String>,
    #[serde(flatten)]
    pub build: Option<BuildFailure>,
}

impl Outcome {
    pub fn new(status: &'static str, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
            tests: 0,
            failed_tests: Vec::new(),
            build: None,
        }
    }
}

pub(super) fn run(work: &Work, options: &Options) -> Trial {
    let command = options.cargo_test(work.root().join("Cargo.lock").is_file());
    run_command(work, command, options.remaining())
}

pub(crate) fn run_command(
    work: &Work,
    mut command: std::process::Command,
    timeout: std::time::Duration,
) -> Trial {
    command.env_remove("RUST_TEST_NOCAPTURE");
    match work.run(command, timeout) {
        Err(message) => Trial::BuildFailed(BuildFailure::from_stderr(message.as_bytes())),
        Ok(run) => from_run(run),
    }
}

/// Interpret a captured Cargo baseline or trial using the same evidence rules.
pub(crate) fn from_run(run: super::sandbox::Run) -> Trial {
    if run.timed_out {
        Trial::Timeout
    } else if run.truncated {
        Trial::Error("Cargo output exceeded the capture limit".into())
    } else {
        parse(run.code, &run.stdout, &run.stderr)
    }
}

// Pretty libtest output identifies a binary only by its position in the
// stream. Keep its inventory and failures together, even for an empty run.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Suite {
    names: Vec<String>,
    failed: Vec<String>,
    ignored: Vec<String>,
}

impl Suite {
    pub(crate) fn inventory(&self) -> (&[String], &[String]) {
        (&self.names, &self.ignored)
    }

    pub(crate) fn failures(&self) -> &[String] {
        &self.failed
    }

    pub(crate) fn ran(&self) -> usize {
        self.names.len() - self.ignored.len()
    }

    fn read<'a>(header: &str, lines: &mut impl Iterator<Item = &'a str>) -> Option<Self> {
        let (count, unit) = header.strip_prefix("running ")?.split_once(' ')?;
        let count = count.parse::<usize>().ok()?;
        if unit != if count == 1 { "test" } else { "tests" } {
            return None;
        }
        let mut suite = Self::default();
        for _ in 0..count {
            let (name, result) = lines.next()?.strip_prefix("test ")?.split_once(" ... ")?;
            if name.is_empty() {
                return None;
            }
            match result {
                "ok" => {}
                "FAILED" => suite.failed.push(name.to_owned()),
                _ if result == "ignored" || result.starts_with("ignored, ") => {
                    suite.ignored.push(name.to_owned());
                }
                _ => return None,
            }
            suite.names.push(name.to_owned());
        }

        let mut summary = lines.next()?;
        if !suite.failed.is_empty() && summary == "failures:" {
            // Captured logs can contain "running N tests". Stop at the
            // failure list or the first summary, never scan past either.
            summary =
                lines.find(|line| *line == "failures:" || line.starts_with("test result:"))?;
            if summary == "failures:" {
                for name in &suite.failed {
                    let listed = lines.next()?.strip_prefix("    ")?;
                    if listed != name && name.strip_suffix(" - should panic") != Some(listed) {
                        return None;
                    }
                }
                summary = lines.next()?;
            }
        }
        suite.check_summary(summary)?;
        suite.names.sort();
        if suite.names.windows(2).any(|pair| pair[0] == pair[1]) {
            return None;
        }
        suite.failed.sort();
        suite.ignored.sort();
        Some(suite)
    }

    fn check_summary(&self, line: &str) -> Option<()> {
        let failed = self.failed.len();
        let passed = self.ran() - failed;
        let ignored = self.ignored.len();
        let status = if failed == 0 { "ok." } else { "FAILED." };
        let expected =
            format!("test result: {status} {passed} passed; {failed} failed; {ignored} ignored;");
        match line.strip_prefix(&expected)? {
            "" | " 0 measured; 0 filtered out;" => Some(()),
            tail => {
                let seconds = tail
                    .strip_prefix(" 0 measured; 0 filtered out; finished in ")?
                    .strip_suffix('s')?
                    .parse::<f64>()
                    .ok()?;
                (seconds.is_finite() && seconds >= 0.0).then_some(())
            }
        }
    }
}

fn parse(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Trial {
    let Ok(text) = std::str::from_utf8(stdout) else {
        return Trial::Error("Cargo output is not valid UTF-8".into());
    };
    let mut compiled = None;
    let mut rust_error = false;
    let mut lines = text.lines().filter(|line| !line.is_empty());
    for line in lines.by_ref() {
        // Cargo emits JSON through build-finished. Records from a test's
        // captured output cannot change the result of compilation.
        if let Ok(event) = serde_json::from_str::<Value>(line) {
            match event["reason"].as_str() {
                Some("compiler-message") if event["message"]["level"] == "error" => {
                    rust_error |= event["message"]["spans"]
                        .as_array()
                        .is_some_and(|spans| spans.iter().any(|s| s["is_primary"] == true));
                }
                Some("build-finished") => {
                    compiled = event["success"].as_bool();
                    break;
                }
                _ => {}
            }
        }
    }
    if compiled != Some(true) {
        let failure = BuildFailure::from_stderr(stderr);
        if compiled == Some(false)
            && code == Some(101)
            && rust_error
            && failure.cause == Cause::Unknown
        {
            return Trial::Unviable;
        }
        return Trial::BuildFailed(failure);
    }
    let mut suites = Vec::new();
    while let Some(header) = lines.next() {
        if header.starts_with("all doctests ran in ") {
            continue;
        }
        let Some(suite) = Suite::read(header, &mut lines) else {
            return Trial::Error("unrecognized libtest result".into());
        };
        suites.push(suite);
    }
    let failed = suites.iter().any(|s| !s.failed.is_empty());
    if code != Some(if failed { 101 } else { 0 }) {
        return Trial::Error("incomplete or inconsistent Cargo test results".into());
    }
    Trial::Tests(suites)
}

impl Trial {
    pub fn conclusive(&self) -> bool {
        matches!(self, Self::Tests(_))
    }

    pub(super) fn classify(&self, repeat: Option<&Self>, original: Option<&Self>) -> Outcome {
        for trial in std::iter::once(self).chain(repeat) {
            match trial {
                Self::Timeout => return Outcome::new("timeout", "Cargo exceeded the time limit"),
                Self::BuildFailed(failure) => {
                    return Outcome {
                        build: Some(failure.clone()),
                        ..Outcome::new("error", failure.message())
                    };
                }
                Self::Error(reason) => return Outcome::new("error", reason),
                _ => {}
            }
        }
        let Self::Tests(suites) = self else {
            return Outcome::new("unviable", "the Rust source did not compile");
        };
        if repeat != Some(self) {
            return Outcome::new("unstable", "the two Cargo runs disagree");
        }
        if let Some(Self::Tests(baseline)) = original
            && !baseline
                .iter()
                .map(Suite::inventory)
                .eq(suites.iter().map(Suite::inventory))
        {
            return Outcome::new("unstable", "Cargo ran a different set of tests");
        }
        let tests = suites.iter().map(Suite::ran).sum();
        if tests == 0 {
            return Outcome::new("empty", "no non-ignored Cargo tests ran");
        }
        let mut failed_tests: Vec<_> = suites.iter().flat_map(|s| &s.failed).cloned().collect();
        failed_tests.sort();
        let (status, reason) = match (original.is_some(), failed_tests.is_empty()) {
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
            tests,
            failed_tests,
            build: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate::sandbox::Run;
    const BUILD: &str = "{\"reason\":\"build-finished\",\"success\":true}\n";
    const OK: &str =
        "running 1 test\ntest cap ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n";
    const FAIL: &str = "running 1 test
test cap ... FAILED
failures:

---- cap stdout ----
test fake ... ok

failures:
    cap

test result: FAILED. 0 passed; 1 failed; 0 ignored;
";
    const EMPTY: &str = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored;\n";

    fn suites(code: i32, runs: &[&str]) -> Trial {
        parse(
            Some(code),
            format!("{BUILD}{}", runs.concat()).as_bytes(),
            b"",
        )
    }

    #[test]
    fn incomplete_capture_takes_priority_over_any_output() {
        let run = || Run {
            code: Some(101),
            stdout: format!("{BUILD}{FAIL}").into_bytes(),
            stderr: b"No space left on device".to_vec(),
            ..Run::default()
        };
        assert_eq!(from_run(run()), suites(101, &[FAIL]));
        assert_eq!(
            from_run(Run {
                truncated: true,
                ..run()
            }),
            Trial::Error("Cargo output exceeded the capture limit".into())
        );
        assert_eq!(
            from_run(Run {
                timed_out: true,
                truncated: true,
                ..run()
            }),
            Trial::Timeout
        );
    }

    #[test]
    fn a_failed_build_on_the_repeat_discards_the_first_test_failure() {
        let pass = suites(0, &[OK]);
        let fail = suites(101, &[FAIL]);
        let repeat = from_run(Run {
            code: Some(101),
            stderr: b"cannot write /PRIVATE: No space left on device".to_vec(),
            ..Run::default()
        });
        assert!(!repeat.conclusive());
        for original in [None, Some(&pass)] {
            let outcome = fail.classify(Some(&repeat), original);
            assert_eq!(outcome.status, "error");
            assert_eq!(outcome.tests, 0);
            assert!(outcome.failed_tests.is_empty());
            assert_eq!(outcome.build.unwrap().cause, Cause::DiskFull);
        }
    }

    #[test]
    fn only_a_repeatable_test_failure_with_stable_coverage_counts() {
        let pass = suites(0, &[OK]);
        let fail = suites(101, &[FAIL]);
        let check = |a: &Trial, b: &Trial| a.classify(Some(b), Some(&pass)).status;
        assert_eq!(pass.classify(Some(&pass), None).status, "passed");
        assert_eq!(fail.classify(Some(&fail), None).status, "failed");
        assert_eq!(check(&fail, &fail), "caught");
        assert_eq!(check(&pass, &pass), "missed");
        assert_eq!(check(&fail, &pass), "unstable");
        assert_eq!(check(&fail, &Trial::Timeout), "timeout");
        let changed = suites(101, &[&FAIL.replace("cap", "other")]);
        assert_eq!(check(&changed, &changed), "unstable");
        let none = suites(0, &[EMPTY]);
        assert_eq!(none.classify(Some(&none), None).status, "empty");
    }

    #[test]
    fn the_same_name_failing_in_different_test_binaries_is_unstable() {
        let original = suites(0, &[OK, OK]);
        let first = suites(101, &[FAIL, OK]);
        let second = suites(101, &[OK, FAIL]);
        let classify = |repeat| first.classify(Some(repeat), Some(&original));
        assert_eq!(classify(&second).status, "unstable");
        let stable = classify(&first);
        assert_eq!(stable.status, "caught");
        assert_eq!(stable.tests, 2);
        assert_eq!(stable.failed_tests, ["cap"]);
        let both = suites(101, &[FAIL, FAIL]);
        let result = both.classify(Some(&both), Some(&original));
        assert_eq!(result.failed_tests, ["cap", "cap"]);
    }

    #[test]
    fn preserve_each_inventory_in_cargo_run_order_including_empty_binaries() {
        let other = OK.replace("cap", "other");
        let original = suites(0, &[OK, EMPTY, &other]);
        for changed in [
            suites(0, &[&other, EMPTY, OK]),
            suites(0, &[EMPTY, OK, &other]),
            suites(0, &[OK, &other]),
        ] {
            assert_eq!(original.classify(Some(&changed), None).status, "unstable");
            assert_eq!(
                changed.classify(Some(&changed), Some(&original)).status,
                "unstable"
            );
        }
    }

    #[test]
    fn a_running_line_in_failure_output_does_not_open_another_suite() {
        let original = suites(0, &[OK, OK]);
        let log = FAIL.replace("test fake", "running 1 test\ntest fake");
        let run = suites(101, &[&log, OK]);
        let result = run.classify(Some(&run), Some(&original));
        assert_eq!(result.status, "caught");
        assert_eq!(result.tests, 2);
        assert_eq!(result.failed_tests, ["cap"]);
    }

    #[test]
    fn ignored_tests_do_not_inflate_the_count_or_supply_missing_results() {
        let mixed = "running 2 tests
test later ... ignored, reason ... here
test cap ... ok
test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s
";
        let run = suites(0, &[mixed]);
        let result = run.classify(Some(&run), None);
        assert_eq!((result.status, result.tests), ("passed", 1));
        let missing = mixed.replace("test later ... ignored, reason ... here\n", "");
        assert!(matches!(suites(0, &[&missing]), Trial::Error(_)));
    }

    #[test]
    fn reject_ambiguous_test_names_or_extra_result_fields() {
        let repeated = "running 2 tests
test cap ... ok
test cap ... FAILED
test result: FAILED. 1 passed; 1 failed; 0 ignored;
";
        assert!(matches!(suites(101, &[repeated]), Trial::Error(_)));
        let extra = OK.replace("ignored;", "ignored; 1 failed;");
        assert!(matches!(suites(0, &[&extra]), Trial::Error(_)));
    }

    #[test]
    fn a_later_failure_cannot_supply_a_missing_summary() {
        let unfinished = FAIL.split_once("test result:").unwrap().0;
        let run = suites(101, &[unfinished, FAIL]);
        assert!(matches!(run, Trial::Error(_)), "{run:?}");
        let mismatch = FAIL.replace("    cap", "    other");
        assert!(matches!(suites(101, &[&mismatch]), Trial::Error(_)));
    }

    #[test]
    fn the_failure_list_omits_the_should_panic_annotation() {
        let expected = "cap - should panic";
        let failure = FAIL.replace("cap ...", "cap - should panic ...");
        let run = suites(101, &[&failure]);
        let result = run.classify(Some(&run), None);
        assert_eq!(result.status, "failed");
        assert_eq!(result.failed_tests, [expected]);
    }

    #[test]
    fn infrastructure_failures_cannot_kill_a_mutant() {
        let rust = b"{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"spans\":[{\"is_primary\":true}]}}\n{\"reason\":\"build-finished\",\"success\":false}\n";
        assert_eq!(parse(Some(101), rust, b""), Trial::Unviable);
        assert!(matches!(
            parse(Some(101), rust, b"No space left on device"),
            Trial::BuildFailed(failure) if failure.cause == Cause::DiskFull
        ));
        for stdout in [
            b"".as_slice(),
            b"{\"reason\":\"build-finished\",\"success\":false}",
        ] {
            assert!(matches!(
                parse(Some(101), stdout, b""),
                Trial::BuildFailed(_)
            ));
        }
        for run in [
            parse(None, format!("{BUILD}{FAIL}").as_bytes(), b""),
            suites(0, &[FAIL]),
            suites(101, &[OK]),
            suites(0, &[&OK.replace("1 passed", "2 passed")]),
            suites(0, &[&OK.replace("running 1 test", "running 2 tests")]),
            suites(101, &[FAIL, "running 1 test\nfailures:\n"]),
            suites(101, &[FAIL, "running 1 test\n", FAIL]),
            suites(0, &[OK, "test leftover ... FAILED\n"]),
            suites(
                0,
                &[&OK.replace("test cap", "test hidden ... UNKNOWN\ntest cap")],
            ),
            suites(0, &[&OK.replace("test result:", "failures:\ntest result:")]),
            suites(101, &[&FAIL.replace("test fake ... ok", OK)]),
            suites(
                101,
                &[&FAIL.replace("test result:", "test result: ok.\ntest result:")],
            ),
        ] {
            assert!(matches!(run, Trial::Error(_)));
        }
    }
}
