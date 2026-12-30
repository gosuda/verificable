//! Both renderers use the same decisions. A plan can fail as a unit, so
//! keep proposed actions separate from successfully installed conversions.
use super::{Mode, generate::Plan, project::Target};
use serde::Serialize;
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub(super) struct Report {
    pub mode: Option<Mode>,
    targets: Vec<TargetReport>,
    changed_files: Vec<String>,
    rerun: Vec<String>,
    applied: usize,
    validated_tests: usize,
}

#[derive(Serialize)]
pub(super) struct TargetReport {
    package: String,
    target: String,
    kind: &'static str,
    path: String,
    exclusions: Vec<String>,
    tests: Vec<Test>,
}

#[derive(Serialize)]
pub(super) struct Test {
    function: String,
    path: String,
    line: usize,
    column: usize,
    action: &'static str,
    proposal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_sha256: Option<String>,
    reason: String,
}

pub(super) struct Location<'a> {
    pub function: &'a str,
    pub path: &'a Path,
    pub start: proc_macro2::LineColumn,
}

fn display(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

impl TargetReport {
    pub fn test(
        &mut self,
        at: &Location<'_>,
        action: &'static str,
        proposal: &str,
        reason: &str,
    ) -> &mut Test {
        self.tests.push(Test {
            function: at.function.into(),
            path: display(at.path),
            line: at.start.line,
            column: at.start.column + 1,
            action,
            proposal: proposal.into(),
            proposal_sha256: None,
            reason: reason.into(),
        });
        self.tests.last_mut().unwrap()
    }
}

impl Report {
    pub fn target(&mut self, root: &Path, package: &str, target: &Target) -> &mut TargetReport {
        let prefix = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
        self.targets.push(TargetReport {
            package: package.into(),
            target: target.name.clone(),
            kind: target.kind,
            path: display(target.path.strip_prefix(root).unwrap_or(&target.path)),
            exclusions: target
                .exclusions
                .iter()
                .map(|s| s.strip_prefix(&prefix).unwrap_or(s).to_owned())
                .collect(),
            tests: Vec::new(),
        });
        self.targets.last_mut().unwrap()
    }

    pub fn installed(&mut self, root: &Path, plan: &Plan<'_>) {
        self.changed_files = plan
            .changes
            .keys()
            .map(|p| display(p.strip_prefix(root).unwrap_or(p)))
            .collect();
        for check in &plan.checks {
            self.applied += check.generated.len();
            self.validated_tests += check.filters.len();
            self.rerun.push(check.command());
        }
    }

    fn discovered(&self) -> usize {
        self.targets.iter().map(|target| target.tests.len()).sum()
    }

    pub fn print_plan(&self) {
        for target in &self.targets {
            println!(
                "package={} target={} kind={} path={}",
                target.package, target.target, target.kind, target.path
            );
            for reason in &target.exclusions {
                println!("  module action=hold proposal=review source reason={reason}");
            }
            for test in &target.tests {
                println!(
                    "  function={} location={}:{} action={} proposal={} reason={}",
                    test.function, test.path, test.line, test.action, test.proposal, test.reason
                );
            }
        }
        println!("Discovered {} test(s).", self.discovered());
    }

    pub fn print_json(&self, result: &Result<(), (u8, String)>) {
        let mut actions = BTreeMap::from([
            ("hold", 0usize),
            ("suggest", 0),
            ("convert", 0),
            ("unchanged", 0),
            ("merge", 0),
            ("conflict", 0),
        ]);
        let mut module_holds = 0;
        for target in &self.targets {
            module_holds += target.exclusions.len();
            for test in &target.tests {
                *actions.entry(test.action).or_default() += 1;
            }
        }
        let status = match result {
            Err((2, _)) => "input_error",
            Err(_) => "validation_error",
            Ok(()) if self.mode == Some(Mode::Preview) => "preview",
            Ok(()) if self.changed_files.is_empty() => "no_changes",
            Ok(()) => "updated",
        };
        // Cargo logs and usage details go to stderr, never inside the report.
        let error = result.as_ref().err();
        let output = json!({
            "command": "generalize",
            "version": env!("CARGO_PKG_VERSION"),
            "mode": self.mode,
            "status": status,
            "exit_code": error.map_or(0, |e| e.0),
            "error": error.and_then(|e| e.1.lines().next()),
            "verified": false,
            "file_verified": false,
            "summary": {
                "discovered": self.discovered(),
                "actions": actions,
                "module_holds": module_holds,
                "applied": self.applied,
                "validated_tests": self.validated_tests,
            },
            "targets": self.targets,
            "changed_files": self.changed_files,
            "rerun": self.rerun,
        });
        println!("{output}");
    }
}
