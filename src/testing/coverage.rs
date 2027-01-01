//! Optional LLVM measurements for native generated inputs. Only the original
//! source ranges of the selected functions count. No measurement decides
//! whether a test passed or whether a proof is required.
mod contracts;
mod llvm;
mod mapping;

use super::{Method, MethodStatus, Status, TestReport, TestTarget};
use crate::Error;
pub(super) use llvm::{Build, Session};
use mapping::Hits;
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt::{self, Write};

#[derive(Clone, Copy, Debug)]
enum State {
    Measured,
    Incomplete,
    Unavailable,
    NotRun,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Incomplete => "incomplete",
            Self::Unavailable => "unavailable",
            Self::NotRun => "not_run",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
struct Count {
    covered: usize,
    total: usize,
}

#[derive(Clone, Debug, Default)]
struct Totals {
    lines: Count,
    regions: Count,
}

#[derive(Clone, Debug, Serialize)]
struct Span {
    start: usize,
    end: usize,
}

/// Line and region coverage for a target, a file or the project. An absent
/// measurement has no counts. A file counts a physical line only once, even
/// when it contains two targets or appears in more than one native module.
#[derive(Clone, Debug)]
pub struct CodeCoverage {
    state: State,
    methods: Vec<Method>,
    reason: Option<&'static str>,
    totals: Option<Totals>,
    // The project sums distinct files and has no single source coordinate system.
    hits: Option<Hits>,
}

impl CodeCoverage {
    fn missing(state: State, reason: &'static str) -> Self {
        Self {
            state,
            methods: Vec::new(),
            reason: Some(reason),
            totals: None,
            hits: None,
        }
    }

    fn measured(methods: Vec<Method>, hits: Hits) -> Self {
        Self {
            state: State::Measured,
            methods,
            reason: None,
            totals: Some(hits.totals()),
            hits: Some(hits),
        }
    }

    fn summarize<'a>(rows: impl Iterator<Item = &'a Self>, project: bool) -> Self {
        let mut result = Self::missing(State::NotRun, "no generated inputs to measure");
        let mut hits = Hits::default();
        let mut totals = Totals::default();
        let mut incomplete = None;
        let mut unavailable = None;
        for row in rows {
            match row.state {
                State::NotRun => continue,
                State::Incomplete => incomplete = row.reason,
                State::Unavailable => unavailable = row.reason,
                State::Measured => {}
            }
            for &method in &row.methods {
                if !result.methods.contains(&method) {
                    result.methods.push(method);
                }
            }
            if project {
                if let Some(counts) = &row.totals {
                    totals.lines.total += counts.lines.total;
                    totals.lines.covered += counts.lines.covered;
                    totals.regions.total += counts.regions.total;
                    totals.regions.covered += counts.regions.covered;
                }
            } else if let Some(data) = &row.hits {
                hits.merge(data);
            }
        }
        if !project {
            hits.include_calls();
            totals = hits.totals();
            if totals.lines.total > 0 {
                result.hits = Some(hits);
            }
        }
        if totals.lines.total > 0 {
            result.totals = Some(totals);
            if incomplete.or(unavailable).is_some() {
                result.state = State::Incomplete;
                result.reason = Some("counts include only measured targets");
            } else {
                result.state = State::Measured;
                result.reason = None;
            }
        } else if let Some(reason) = incomplete {
            return Self::missing(State::Incomplete, reason);
        } else if let Some(reason) = unavailable {
            return Self::missing(State::Unavailable, reason);
        }
        result
    }

    /// Combine the results of the project's distinct source files.
    #[doc(hidden)]
    pub fn project<'a>(files: impl Iterator<Item = &'a Self>, error: Option<&Error>) -> Self {
        match error {
            Some(Error::Timeout(_)) => {
                Self::missing(State::Incomplete, "project discovery timed out")
            }
            Some(_) => Self::missing(State::NotRun, "the project could not start any tests"),
            None => Self::summarize(files, true),
        }
    }

    /// An invalid file cannot supply test results or coverage.
    #[doc(hidden)]
    pub fn rejected() -> Self {
        Self::missing(State::NotRun, "the input was rejected before testing")
    }

    /// Stable machine-readable representation. Ranges are inclusive.
    pub fn json(&self) -> Value {
        json!({
            "status": self.state.name(),
            "methods": self.methods.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            "lines": self.totals.as_ref().map(|t| &t.lines),
            "regions": self.totals.as_ref().map(|t| &t.regions),
            "uncovered": self.hits.as_ref().map(Hits::uncovered),
            "reason": self.reason,
            "excluded": ["shrinking", "replay", "miri", "dst"],
        })
    }

    /// Append a measured source file to a line-only LCOV trace.
    #[doc(hidden)]
    pub fn write_lcov(&self, path: &str, out: &mut String) {
        let (Some(hits), Some(totals)) = (&self.hits, &self.totals) else {
            return;
        };
        let _ = writeln!(out, "SF:{path}");
        for (&line, &count) in &hits.lines {
            let _ = writeln!(out, "DA:{line},{count}");
        }
        let _ = writeln!(
            out,
            "LF:{}\nLH:{}\nend_of_record",
            totals.lines.total, totals.lines.covered
        );
    }
}

impl fmt::Display for CodeCoverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "code_coverage status={}", self.state.name())?;
        if let Some(totals) = &self.totals {
            let methods: Vec<_> = self.methods.iter().map(|m| m.as_str()).collect();
            write!(
                f,
                " methods={} lines={}/{} regions={}/{}",
                methods.join(","),
                totals.lines.covered,
                totals.lines.total,
                totals.regions.covered,
                totals.regions.total
            )?;
        }
        if let Some(hits) = &self.hits {
            let spans = hits.uncovered();
            write!(f, " uncovered=")?;
            if spans.is_empty() {
                write!(f, "none")?;
            }
            for (i, span) in spans.iter().enumerate() {
                if i > 0 {
                    write!(f, ",")?;
                }
                write!(f, "{}", span.start)?;
                if span.start != span.end {
                    write!(f, "-{}", span.end)?;
                }
            }
        }
        write!(f, " excluded=shrinking,replay,miri,dst")?;
        if let Some(reason) = self.reason {
            write!(f, " reason={reason}")?;
        }
        Ok(())
    }
}

fn unmeasured(target: &TestTarget, error: Option<&Error>) -> CodeCoverage {
    use State::*;
    let (state, reason) = if target.status == Status::Unsupported {
        (NotRun, "unsupported target")
    } else if target.methods.is_empty() {
        (NotRun, "proof targets have no generated test inputs")
    } else if matches!(error, Some(Error::Timeout(_))) {
        (
            Incomplete,
            "the time limit expired before measurement completed",
        )
    } else if matches!(
        error,
        Some(Error::Tool {
            stage: "test-build",
            ..
        })
    ) {
        (Unavailable, "the native test program did not compile")
    } else if error.is_some() {
        (
            Unavailable,
            "the test stopped before native coverage could be collected",
        )
    } else if target
        .methods
        .iter()
        .any(|m| m.status == MethodStatus::Missing)
    {
        (Unavailable, "a required native test method could not run")
    } else {
        (NotRun, "no native generated test ran")
    };
    CodeCoverage::missing(state, reason)
}

impl TestReport {
    pub(super) fn exclude_coverage(&mut self, reason: &'static str) {
        let coverage = Box::new(CodeCoverage::missing(State::NotRun, reason));
        for target in &mut self.targets {
            target.code_coverage = Some(coverage.clone());
        }
        self.code_coverage = Some(coverage);
    }

    pub(super) fn finish_coverage(&mut self) {
        for target in &mut self.targets {
            if target.code_coverage.is_none() {
                target.code_coverage = Some(Box::new(unmeasured(target, self.error.as_ref())));
            }
        }
        let rows = self
            .targets
            .iter()
            .filter_map(|t| t.code_coverage.as_deref());
        let mut result = CodeCoverage::summarize(rows, false);
        if self.targets.is_empty()
            && let Some(error) = &self.error
        {
            result = match error {
                Error::Timeout(_) => CodeCoverage::missing(State::Incomplete, "the file timed out"),
                _ => CodeCoverage::missing(State::Unavailable, "the file could not be tested"),
            };
        }
        self.code_coverage = Some(Box::new(result));
    }
}
