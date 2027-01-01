//! The combined check uses the usual selection, projection, test generation
//! and registered scenario execution. Keep their outcomes independent, even
//! when a proof tool or an individual program fails.
use super::{
    super::{Status, TestReport, Tester, analyze, dst::Options},
    cargo, dst, modules,
};
use crate::{Error, Scope, workspace::canonical};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub enum WorkspaceMethod {
    Proof,
    Property,
    Simulation,
}

// A hunk outside a function could change a constant, import or type used
// anywhere in the file. Include its whole file in that case. Do not guess
// cross-file dependencies from unqualified names.
fn changes(text: &str, file: &analyze::File, lines: Option<BTreeSet<usize>>) -> Vec<bool> {
    let all = || vec![true; file.functions.len()];
    let Some(lines) = lines else { return all() };
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let line = |offset| starts.partition_point(|&s| s <= offset);
    let touched = |range: &Range<usize>, offset| {
        lines.range(line(range.start + offset)..=line(range.end.saturating_sub(1) + offset))
    };
    let mut covered = BTreeSet::new();
    let mut selected: Vec<_> = file
        .functions
        .iter()
        .map(|f| {
            let mut matching = touched(&f.range, 0).peekable();
            let matches = matching.peek().is_some();
            covered.extend(matching.copied());
            matches
        })
        .collect();
    if covered != lines {
        return all();
    }

    // PBT records each retained item, including dependencies of the
    // contract. A changed impl selects users of any part of that impl.
    let items: Vec<_> = file
        .items
        .iter()
        .map(|item| touched(item, file.offset).next().is_some())
        .collect();
    let mut callers = BTreeMap::<&str, Vec<usize>>::new();
    let mut pending = Vec::new();
    for (i, f) in file.functions.iter().enumerate() {
        if f.plan
            .as_ref()
            .is_ok_and(|plan| plan.kept.keys().any(|&item| items[item]))
        {
            selected[i] = true;
        }
        if selected[i] {
            pending.push(f.name.as_str());
        }
        for site in file.scan.calls.get(&f.name).into_iter().flatten() {
            callers.entry(&site.callee).or_default().push(i);
        }
    }
    while let Some(name) = pending.pop() {
        for &i in callers.get(name).into_iter().flatten() {
            if !selected[i] {
                selected[i] = true;
                pending.push(&file.functions[i].name);
            }
        }
    }
    selected
}

impl Tester {
    /// For the combined CLI only. No new public proof or testing semantics.
    /// Include the Cargo baseline in elapsed time. The requested timeout
    /// remains stable in the property and simulation cache keys.
    #[doc(hidden)]
    pub fn check_workspace(
        &self,
        root: &Path,
        start: Instant,
        options: Options,
        mut select: impl FnMut(&Path, &str) -> Result<Option<BTreeSet<usize>>, Error>,
        mut record: impl FnMut(WorkspaceMethod, &Path, TestReport, Duration),
    ) -> Result<(), Error> {
        use WorkspaceMethod::*;
        self.validate(None)?;
        let root = canonical(root)?;
        let (project, snapshot) = self.verifier.workspace(start, |runner| {
            let project = cargo::discover(&root, runner, true)?;
            let snapshot = dst::snapshot(runner, &project.suites, self, &options);
            Ok((project, snapshot))
        })?;
        let sources = modules::collect(project.roots, start, self.verifier.timeout)?;
        for source in sources {
            let path = source.path.strip_prefix(&root).unwrap_or(&source.path);
            let text = source.text?;
            let lines = select(path, &text)?;
            if lines.as_ref().is_some_and(BTreeSet::is_empty) {
                continue;
            }
            let tester = Self {
                edition: source.edition,
                ..self.clone()
            };
            let mut file = analyze::analyze(&text)?;
            source.modules.apply(&mut file);
            if file.functions.is_empty() {
                continue;
            }
            let included = changes(&text, &file, lines);
            for method in [Proof, Property] {
                let (mut report, mut selected) = tester.prepare(&file, None, false)?;
                let mut whole = true;
                (selected, report.targets) = selected
                    .into_iter()
                    .zip(report.targets)
                    .zip(&included)
                    .filter_map(|((f, target), keep)| {
                        let proof = target.status == Status::ProofRequired;
                        if proof != (method == Proof) {
                            return None;
                        }
                        whole &= keep;
                        keep.then_some((f, target))
                    })
                    .unzip();
                if selected.is_empty() {
                    continue;
                }
                if selected.len() != file.functions.len() {
                    report.scope = Scope::Partial;
                }
                let began = Instant::now();
                if start.elapsed() >= self.verifier.timeout {
                    report.error = Some(Error::Timeout("project"));
                    for t in &mut report.targets {
                        t.status = Status::TimedOut;
                        t.reason = Some("no time left in the shared budget".into());
                    }
                } else if method == Proof && crate::process::cargo_hax().is_err() {
                    for t in &mut report.targets {
                        t.reason =
                            Some("cargo-hax is missing. Run cargo verificable doctor".into());
                    }
                } else if method == Proof && !whole {
                    // A selected caller's original proof includes the full
                    // transitive closure, even if its helpers did not change.
                    for (i, f) in selected.into_iter().enumerate() {
                        if start.elapsed() >= self.verifier.timeout {
                            // Previous roots have already emitted their own evidence.
                            report.targets.drain(..i);
                            report.error = Some(Error::Timeout("project"));
                            for t in &mut report.targets {
                                t.status = Status::TimedOut;
                                t.reason = Some("no time left in the shared budget".into());
                            }
                            record(Proof, path, report, Duration::ZERO);
                            break;
                        }
                        let began = Instant::now();
                        let mut result =
                            tester.test_file(&text, &file, Some(&f.name), start, false)?;
                        // The same helper may be required by multiple roots.
                        // Count only the selected root of each such proof.
                        result.targets.retain(|t| t.name == f.name);
                        result.file_verified = false;
                        record(Proof, path, result, began.elapsed());
                    }
                    continue;
                } else {
                    report =
                        tester.run_prepared(&text, &file, None, start, false, (report, selected));
                }
                record(method, path, report, began.elapsed());
            }
        }
        // Registered scenarios may exercise any member through another
        // crate. They remain in scope even for a source-only patch.
        for suite in project.suites {
            let path = suite
                .path
                .strip_prefix(&root)
                .unwrap_or(&suite.path)
                .to_owned();
            let began = Instant::now();
            let result = suite.run(self, start, &options, None, snapshot.as_ref());
            record(Simulation, &path, result, began.elapsed());
        }
        Ok(())
    }
}
