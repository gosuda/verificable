//! A nonzero Cargo exit is insufficient. Require exactly one test in the
//! selected library and the panic from our assertion, after the call returned.
use super::{Check, Mutation, Sandbox, incomplete};
use crate::mutate::{options::Scope, sandbox::Run, working_copy};
use serde_json::Value;
use std::{fs, path::Path, time::Duration};

#[derive(Debug, PartialEq, Eq)]
struct Observation {
    failed: bool,
    filtered: usize,
}

struct Expected<'a> {
    test: &'a str,
    message: String,
    file: &'a str,
    line: usize,
}

pub(super) fn confirm(
    sandbox: &Sandbox,
    m: &Mutation,
    timeout: Duration,
    test: &str,
    code: &str,
    returned: Option<&str>,
) -> Check<()> {
    let result =
        returned.ok_or_else(|| incomplete("PBT did not record the edited return value."))?;
    let function = m.function.as_deref().unwrap_or_default();
    let mut expected = Expected {
        test,
        file: &m.file,
        line: 0,
        message: format!("{function} returned {result}"),
    };
    let mut inventory = None;
    for changed in [false, true] {
        let mut run = || {
            let work = working_copy(sandbox, changed.then_some(m))
                .map_err(|_| incomplete("Could not prepare the regression test copy."))?;
            let file = work.root().join(&m.file);
            let mut source = fs::read_to_string(&file)
                .map_err(|_| incomplete("Could not read the library copy."))?;
            source.push('\n');
            source.push_str(code);
            // The final two lines are the property assertion and closing brace.
            expected.line = source.lines().count() - 1;
            fs::write(&file, source)
                .map_err(|_| incomplete("Could not append the unit test to the copy."))?;
            let mut cmd =
                Scope::regression(&m.package, work.root().join("Cargo.lock").is_file(), test);
            cmd.env_remove("RUST_TEST_NOCAPTURE")
                .env("RUST_BACKTRACE", "0");
            let output = work
                .run(cmd, timeout)
                .map_err(|_| incomplete("Could not start Cargo for the regression."))?;
            expected.read(&output, &file)
        };
        let first = run()?;
        if first != run()? {
            return Err(incomplete("The two regression test runs disagree."));
        }
        if inventory
            .replace(first.filtered)
            .is_some_and(|n| n != first.filtered)
        {
            return Err(incomplete(
                "The library test inventory changed during regression replay.",
            ));
        }
        if first.failed != changed {
            return Err(incomplete(if changed {
                "The new unit test did not catch the recorded edit."
            } else {
                "The new unit test failed on the original library."
            }));
        }
    }
    Ok(())
}

impl Expected<'_> {
    fn read(&self, run: &Run, file: &Path) -> Check<Observation> {
        if run.timed_out {
            return Err(incomplete("The regression test command timed out."));
        }
        if run.truncated {
            return Err(incomplete("Regression output exceeded the capture limit."));
        }
        let text =
            std::str::from_utf8(&run.stdout).map_err(|_| incomplete("Invalid Cargo output."))?;
        let invalid = incomplete("Could not confirm exactly one run of the new library test.");
        let mut lines = text.lines().filter(|line| !line.is_empty());
        let mut library = false;
        loop {
            let line = lines.next().ok_or(invalid)?;
            let event: Value = serde_json::from_str(line).map_err(|_| invalid)?;
            match event["reason"].as_str() {
                Some("compiler-artifact")
                    if event["profile"]["test"] == true && event["executable"].is_string() =>
                {
                    let path = event["target"]["src_path"].as_str().ok_or(invalid)?;
                    if library
                        || event["fresh"] != false
                        || Path::new(path) != file
                        || event["target"]["kind"] != serde_json::json!(["lib"])
                    {
                        return Err(invalid);
                    }
                    library = true;
                }
                Some("build-finished") if event["success"] == false => {
                    return Err(incomplete("Cargo could not build the regression test."));
                }
                Some("build-finished") if library && event["success"] == true => break,
                Some("compiler-message" | "compiler-artifact" | "build-script-executed") => {}
                _ => return Err(invalid),
            }
        }
        if lines.next() != Some("running 1 test") {
            return Err(invalid);
        }
        let name = self.test;
        let label = format!("test {name} ... ");
        let failed = match (run.code, lines.next().and_then(|s| s.strip_prefix(&label))) {
            (Some(0), Some("ok")) => false,
            (Some(101), Some("FAILED")) => true,
            _ => return Err(invalid),
        };
        // The failure block has at most seven lines, plus one summary.
        let mut rest: Vec<_> = lines.take(9).collect();
        let filtered = summary(rest.pop().ok_or(invalid)?, failed).ok_or(invalid)?;
        if failed {
            if !self.assertion(&rest) {
                return Err(incomplete(
                    "The test failed without the expected assertion and return value. A panic is inconclusive.",
                ));
            }
        } else if !rest.is_empty() {
            return Err(invalid);
        }
        Ok(Observation { failed, filtered })
    }

    fn assertion(&self, lines: &[&str]) -> bool {
        let [
            "failures:",
            header,
            panic,
            message,
            notes @ ..,
            "failures:",
            listed,
        ] = lines
        else {
            return false;
        };
        if *header != format!("---- {} stdout ----", self.test)
            || *listed != format!("    {}", self.test)
            || *message != self.message
            || !matches!(
                notes,
                [] | [
                    "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace"
                ]
            )
        {
            return false;
        }
        let Some((thread, location)) = panic.split_once(" panicked at ") else {
            return false;
        };
        let Some(id) = thread.strip_prefix(&format!("thread '{}'", self.test)) else {
            return false;
        };
        if !id.is_empty()
            && !id
                .strip_prefix(" (")
                .and_then(|s| s.strip_suffix(')'))
                .is_some_and(|n| n.parse::<u64>().is_ok())
        {
            return false;
        }
        location
            .strip_suffix(&format!(":{}:5:", self.line))
            .is_some_and(|file| Path::new(self.file).ends_with(file))
    }
}

fn summary(line: &str, failed: bool) -> Option<usize> {
    let counts = if failed {
        "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; "
    } else {
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; "
    };
    let (filtered, tail) = line.strip_prefix(counts)?.split_once(" filtered out;")?;
    if !tail.is_empty() {
        let secs = tail
            .strip_prefix(" finished in ")?
            .strip_suffix('s')?
            .parse::<f64>()
            .ok()?;
        if !secs.is_finite() || secs < 0.0 {
            return None;
        }
    }
    filtered.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAILURE: &str = r#"{"reason":"compiler-artifact","fresh":false,"profile":{"test":true},"executable":"tests","target":{"kind":["lib"],"src_path":"project/src/lib.rs"}}
{"reason":"build-finished","success":true}
running 1 test
test regression ... FAILED
failures:
---- regression stdout ----
thread 'regression' (42) panicked at src/lib.rs:17:5:
cap returned 1
failures:
    regression
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s
"#;

    #[test]
    fn check_the_target_test_location_and_value_even_with_a_failed_exit() {
        let parse = |run| {
            Expected {
                test: "regression",
                file: "src/lib.rs",
                line: 17,
                message: "cap returned 1".into(),
            }
            .read(&run, Path::new("project/src/lib.rs"))
        };
        let output = || Run {
            code: Some(101),
            stdout: FAILURE.as_bytes().to_vec(),
            ..Run::default()
        };
        let confirmed = parse(output()).unwrap();
        assert!(confirmed.failed);
        assert_eq!(confirmed.filtered, 3);
        for run in [
            Run {
                code: None,
                ..output()
            },
            Run {
                code: Some(0),
                ..output()
            },
            Run {
                timed_out: true,
                ..output()
            },
            Run {
                truncated: true,
                ..output()
            },
        ] {
            assert_eq!(parse(run).unwrap_err().status, "incomplete");
        }
        for (from, to) in [
            ("\"fresh\":false", "\"fresh\":true"),
            ("project/src/lib.rs", "other/src/lib.rs"),
            ("running 1 test", "running 0 tests"),
            ("test regression", "test another"),
            ("17:5:", "3:5:"),
            ("returned 1", "returned 2"),
            ("1 failed", "2 failed"),
            ("3 filtered out", "? filtered out"),
            ("failures:\n    regression", "failures:\n    other"),
            ("0.00s", "0.00s\nrunning 0 tests"),
        ] {
            let run = Run {
                stdout: FAILURE.replace(from, to).into_bytes(),
                ..output()
            };
            assert_eq!(parse(run).unwrap_err().status, "incomplete", "{from}");
        }
    }
}
