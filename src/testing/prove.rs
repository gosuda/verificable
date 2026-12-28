//! Prove the functions that Lean can check in a file that also holds others.
//! The proof commands refuse such a file when an excluded function has a
//! contract. Here the tests cover those functions, so they are left out.
use super::{
    Status, TestReport, Tester,
    analyze::{self, File},
};
use crate::{Error, Scan, Verifier};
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
    let targets = |scan: &Scan| scan.json()["targets"].clone();
    let whole = crate::scan(&text, None).map_err(|e| e.to_string())?;
    if targets(&whole) != targets(&file.scan) {
        return Err("another function in this file affects its meaning".into());
    }
    let scan = crate::scan(&text, function).map_err(|e| e.to_string())?;
    match scan.blockers.is_empty() {
        true => Ok(text),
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
        let source = match projection(source, file, function) {
            Ok(source) => source,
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
            || report
                .targets
                .iter()
                .any(|t| matches!(t.status, Status::Failed | Status::TimedOut));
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
        match verifier.verify_selected(&source, function) {
            Ok(proof) => {
                let proved = |name: &str| proof.scan.targets.iter().any(|t| t.name == name);
                for &i in provable {
                    let target = &mut report.targets[i];
                    if proved(&target.name) {
                        target.status = Status::Verified;
                        target.reason = None;
                    }
                }
            }
            Err(error) => {
                let (status, reason) = match &error {
                    Error::OpenGoals { .. } if provable.len() > 1 => (
                        Status::OpenGoals,
                        "Lean left a goal open in this proof run. Select one function to see which one",
                    ),
                    Error::OpenGoals { .. } => (Status::OpenGoals, "Lean left a goal open"),
                    Error::Timeout(_) => (Status::TimedOut, "the proof did not finish in time"),
                    _ => (Status::ProofRequired, "the proof tools failed"),
                };
                conclude(report, status, Some(reason.into()));
                report.error = Some(error);
            }
        }
    }
}
