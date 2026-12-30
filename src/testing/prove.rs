//! Prove the functions that Lean can check in a file that also holds others.
//! The proof commands refuse such a file when an excluded function has a
//! contract. Here the tests cover those functions, so they are left out.
use super::{
    Status, TestReport, Tester,
    analyze::{self, File},
};
use crate::{Error, Scan, Scope, Verifier};
use std::time::Instant;

/// Blank the excluded functions. The proof targets must not change at all,
/// or a missing declaration could give them another meaning.
fn projection(source: &str, file: &File, function: Option<&str>) -> Result<String, String> {
    let mut bytes = source.as_bytes().to_vec();
    for excluded in file
        .functions
        .iter()
        .filter(|f| f.outside_proof.is_some() && f.callable)
    {
        analyze::blank(&mut bytes, excluded.range.clone());
    }
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    check_projection(source, &text, file, function)?;
    Ok(text)
}

fn check_projection(
    original: &str,
    text: &str,
    file: &File,
    function: Option<&str>,
) -> Result<(), String> {
    let targets = |scan: &Scan| scan.json()["targets"].clone();
    let whole = crate::scan(text, None).map_err(|e| e.to_string())?;
    if targets(&whole) != targets(&file.scan) {
        return Err("another function in this file affects its meaning".into());
    }
    // A replacement of the same byte length can preserve every scan field.
    for t in &whole.targets {
        if !matches!(
            (original.get(t.start..t.end), text.get(t.start..t.end)),
            (Some(a), Some(b)) if a == b
        ) {
            return Err(format!("projection changed the source of {}", t.name));
        }
    }
    let scan = crate::scan(text, function).map_err(|e| e.to_string())?;
    match scan.blockers.is_empty() {
        true => Ok(()),
        false => Err(scan.blockers.join("; ")),
    }
}

impl Tester {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prove(
        &self,
        source: &str,
        file: &File,
        function: Option<&str>,
        start: Instant,
        tested: bool,
        report: &mut TestReport,
        provable: &[usize],
    ) {
        let conclude = |report: &mut TestReport, status, reason: Option<String>| {
            for &i in provable {
                report.targets[i].status = status;
                report.targets[i].reason = reason.clone();
            }
        };
        let projected = match projection(source, file, function) {
            Ok(projected) => projected,
            Err(reason) => {
                let reason = format!("Lean cannot check it in this file: {reason}");
                return conclude(report, Status::ProofRequired, Some(reason));
            }
        };
        if !self.prove {
            return;
        }
        let left = self.verifier.timeout.saturating_sub(start.elapsed());
        let stopped = report.error.is_some()
            || report.targets.iter().any(|t| {
                matches!(
                    t.status,
                    Status::Failed | Status::Incomplete | Status::TimedOut
                )
            });
        if stopped {
            let reason = "the proof did not start, because a test did not pass";
            return conclude(report, Status::ProofRequired, Some(reason.into()));
        }
        let verifier = Verifier {
            timeout: left,
            // The tests already created the directory itself.
            keep: match (&self.verifier.keep, tested) {
                (Some(dir), true) => Some(dir.join("proof")),
                (keep, _) => keep.clone(),
            },
            ..self.verifier.clone()
        };
        match verifier.verify_projection(source, &projected, function, self.edition) {
            Ok(proof) => {
                let proved = |name: &str| proof.scan.targets.iter().any(|t| t.name == name);
                for &i in provable {
                    let target = &mut report.targets[i];
                    if proved(&target.name) {
                        target.status = Status::Verified;
                        target.reason = None;
                    }
                }
                // A projection can cover its entire input after omitting tested functions.
                report.file_verified = file.scan.scope == Scope::File
                    && proof.scan.scope == Scope::File
                    && report.exit_code() == 0;
            }
            Err(error) => {
                let (status, reason) = match &error {
                    Error::OpenGoals { .. } if provable.len() > 1 && function.is_some() => (
                        Status::OpenGoals,
                        "Lean left a goal open for the selected function or one of its dependencies",
                    ),
                    Error::OpenGoals { .. } if provable.len() > 1 => (
                        Status::OpenGoals,
                        "Lean left a goal open in this proof run. Select one function to see which one",
                    ),
                    Error::OpenGoals { .. } => (Status::OpenGoals, "Lean left a goal open"),
                    Error::Input(reason) => (Status::ProofRequired, reason.as_str()),
                    Error::Timeout(_) => (Status::TimedOut, "the proof did not finish in time"),
                    _ => (Status::ProofRequired, "the proof tools failed"),
                };
                conclude(report, status, Some(reason.into()));
                report.error = Some(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Workspace, testing::Edition};
    use std::fs;

    #[test]
    fn rust_2018_projects_keep_pbt_results_and_refuse_proofs() {
        let workspace = Workspace::create(None).unwrap();
        let root = workspace.dir();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='sample'\nversion='0.1.0'\nedition.workspace=true\n\
             [workspace.package]\nedition='2018'\n[lib]\npath='lib.rs'\n",
        )
        .unwrap();
        fs::write(
            root.join("lib.rs"),
            "pub fn half(n: u8) -> u8 { n / 2 }
             #[hax_lib::ensures(|r| r == x)] pub fn signed(x: i32) -> i32 { x }",
        )
        .unwrap();
        let tester = Tester {
            prove: true,
            cases: 4,
            ..Tester::default()
        };
        let (_, report) = tester.project_files(root).unwrap().next().unwrap();
        assert_eq!(report.edition, Edition::Rust2018);
        assert_eq!(report.exit_code(), 2);
        assert_eq!(report.targets[0].status, Status::ProofRequired);
        assert_eq!(report.targets[1].status, Status::Tested);
        assert!(!report.file_verified);
        let Some(Error::Input(reason)) = &report.error else {
            panic!("{report:?}");
        };
        assert!(reason.contains("2018") && reason.contains("2021") && reason.contains("2024"));
        assert_eq!(report.targets[0].reason.as_ref(), Some(reason));
    }

    #[test]
    fn a_scan_cannot_distinguish_a_same_length_change_to_the_proof_target() {
        let original = "#[hax_lib::ensures(|r| r == x)] fn take(x: u8, y: u8) -> u8 { x }
            #[hax_lib::ensures(|r| r > 0)] fn tested(x: i32) -> i32 { x }";
        let file = analyze::analyze(original).unwrap();
        for function in [None, Some("take")] {
            let projected = projection(original, &file, function).unwrap();
            assert!(!projected.contains("tested"));
            for changed in [
                projected.replace("{ x }", "{ y }"),
                projected.replace("r == x", "r == y"),
            ] {
                assert_eq!(
                    crate::scan(&changed, None).unwrap().json(),
                    crate::scan(&projected, None).unwrap().json()
                );
                assert_eq!(
                    check_projection(original, &changed, &file, function).unwrap_err(),
                    "projection changed the source of take"
                );
            }
        }
    }
}
