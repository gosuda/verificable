//! A report describes work. It is not authority to skip a test. Keep a
//! separate, domain-specific receipt for the exact JSON in the same trusted
//! storage as incremental checks. Its payload is a marker, never a reusable
//! pair, test name, raw event or failure log. A fresh run ignores the marker.
use super::{
    Attempt, Failure, Observation, Options, Report, Site, Target, report::MAX_BYTES, select,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, fmt::Write as _, path::Path};
use verificable::incremental::{self, Entry, Key, Method, Mode};

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(64);
    for byte in bytes {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Identity {
    schema: u8,
    workspace_sha256: String,
    scope_sha256: String,
    inventory_sha256: Option<String>,
    checkpointed: bool,
    restored_attempts: usize,
}

impl Identity {
    pub fn new(
        root: &Path,
        workspace: [u8; 32],
        options: &Options,
        diff: Option<[u8; 32]>,
    ) -> Self {
        let mut digest = Sha256::new_with_prefix(b"verificable.fault.workspace.v1\0");
        digest.update(workspace);
        digest.update(root.as_os_str().as_encoded_bytes());
        // --workspace and the default sample have the same sites and tests.
        // Limits and timeout can change. All selectors and patch bytes must match.
        let scope = (
            &options.package,
            &options.file,
            diff,
            options.lib,
            &options.test,
            &options.id,
            options.nth,
            &options.action,
        );
        Self {
            schema: 1,
            workspace_sha256: hex(&digest.finalize()),
            scope_sha256: hex(&Sha256::digest(serde_json::to_vec(&scope).unwrap())),
            inventory_sha256: None,
            checkpointed: false,
            restored_attempts: 0,
        }
    }
}

fn receipt(value: &Value) -> Entry {
    let mut key = Key::new();
    key.add("fault-resume-v1")
        .add(serde_json::to_vec(value).unwrap());
    Entry::new(Method::Fault, "resume", Some(key))
}

fn marker() -> Value {
    json!({"fault_checkpoint": 1})
}

// Keep the accounting for the marker separate. The outer incremental counters
// count actual pairs and only a complete, passing run can publish those.
pub(super) fn checkpoint(value: &mut Value) {
    if !incremental::active() {
        return;
    }
    value["resume"]["checkpointed"] = json!(true);
    let (_, stats) = incremental::run(Mode::Reuse, || receipt(value).store(&marker()));
    if stats.stored != 1 {
        value["resume"]["checkpointed"] = json!(false);
    }
}

#[derive(Deserialize)]
pub(super) struct Previous {
    resume: Identity,
    sites: Vec<Site>,
    original_tests: usize,
    observations: Vec<Observation>,
    attempts: Vec<Attempt>,
    remaining: VecDeque<Target>,
    unobserved: Vec<String>,
}

fn invalid() -> Failure {
    (
        2,
        "expected an unfinished fault --run JSON report for --resume".into(),
    )
}

impl Previous {
    pub fn load(path: &Path, report: &Report) -> Result<Self, Failure> {
        let text = select::read(path, MAX_BYTES as u64 + 2).map_err(|_| invalid())?;
        let value: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
        let Some(current) = &report.resume else {
            return Err((
                2,
                "cannot fingerprint this locked workspace for --resume".into(),
            ));
        };
        if !matches!(value["exit_code"].as_u64(), Some(3 | 7 | 8 | 124))
            || value["resume"]["schema"] != 1
        {
            return Err(invalid());
        }
        if value["resume"]["workspace_sha256"] != current.workspace_sha256
            || value["resume"]["scope_sha256"] != current.scope_sha256
        {
            return Err((
                2,
                "workspace, source, lockfile or fault selection changed since the saved run".into(),
            ));
        }

        let mut policy = json!({});
        incremental::annotate(&mut policy);
        let reuse =
            value["resume"]["checkpointed"] == true && policy["incremental"]["mode"] == "reuse";
        if reuse
            && !incremental::run(Mode::Reuse, || {
                receipt(&value)
                    .lookup(|saved| (*saved == marker()).then_some(()))
                    .is_some()
            })
            .0
        {
            return Err((2, "fault report changed or private checkpoint unavailable. Use --fresh to repeat all checks".into()));
        }

        let mut prior: Self = serde_json::from_value(value).map_err(|_| invalid())?;
        if prior.remaining.is_empty() && prior.unobserved.is_empty() {
            return Err(invalid());
        }
        if !reuse {
            // A report alone cannot remove even one trial from the campaign.
            prior.observations.clear();
            prior.attempts.clear();
            prior.remaining.clear();
        } else if prior
            .attempts
            .last()
            .is_some_and(|a| a.status == "interrupted")
        {
            prior.attempts.pop();
        }
        Ok(prior)
    }

    pub fn validate_sites(&self, sites: &[Site]) -> Result<(), Failure> {
        if json!(self.sites) != json!(sites)
            || (!self.remaining.is_empty() && self.observations.is_empty())
        {
            return Err((2, "fault sites changed since the saved run".into()));
        }
        Ok(())
    }

    pub fn first_site(&self) -> usize {
        self.observations.len() - usize::from(!self.remaining.is_empty())
    }

    // Even cargo metadata can exhaust a short continuation budget. Only a
    // private receipt left observations in this object. Report the old scope
    // without executing it. The next run must rediscover all live sites.
    pub fn metadata_timeout(mut self, report: &mut Report, limit: usize) {
        if !self.observations.is_empty() {
            report.discover(std::mem::take(&mut self.sites));
            report.select(self.first_site(), limit);
            self.restore(report);
        }
    }

    pub fn restore(self, report: &mut Report) {
        if self.observations.is_empty() {
            return;
        }
        // Preserve the last confirmed prefix if a continuation times out
        // while repeating the clean baseline. A later run must retry it.
        report.original_tests = self.original_tests;
        report.observations = self.observations;
        report.attempts = self.attempts;
        report.remaining = self.remaining;
        report.timing.attempt_ms.resize(report.attempts.len(), None);
        if let Some(id) = &mut report.resume {
            id.inventory_sha256 = self.resume.inventory_sha256;
            id.restored_attempts = report.attempts.len();
        }
    }
}

pub(super) fn inventory(
    report: &mut Report,
    prior: Option<&Previous>,
    digest: &[u8; 32],
) -> Result<(), Failure> {
    let current = hex(digest);
    if let Some(id) = &mut report.resume {
        id.inventory_sha256 = Some(current.clone());
    }
    if let Some(expected) = prior.and_then(|p| p.resume.inventory_sha256.as_ref())
        && expected != &current
    {
        return Err((2, "Cargo test inventory changed since the saved run".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_metadata_timeout_preserves_the_failure_without_restoring_source_edits() {
        let text = "pub fn read() -> Result<(), String> { Ok(()) }";
        let sites = crate::fault::source::discover("src/lib.rs", text).unwrap();
        let id = &sites[0].id;
        let options = Options::parse(vec!["--run".into()]).unwrap();
        let mut identity = Identity::new(Path::new("sample"), [0; 32], &options, None);
        identity.checkpointed = true;
        let prior: Previous = serde_json::from_value(json!({
            "resume": identity, "sites": sites, "original_tests": 1,
            "observations": [{"id":id,"status":"observed","calls":1,
                              "successful":1,"calls_sha256":"digest"}],
            "attempts": [{"id":id,"nth":1,"action":"fail","status":"failed",
                          "failed_tests":["suite 1: test"]}],
            "remaining": [{"id":id,"nth":1,"action":"lose-response"}],
            "unobserved": []
        }))
        .unwrap();
        let mut report = Report::default();
        prior.metadata_timeout(&mut report, usize::MAX);
        report.finish(true, Some(&(124, "cargo metadata timed out".into())));
        assert_eq!(report.exit_code, 7);
        assert_eq!(report.summary.selected, 1);
        assert_eq!(report.remaining.len(), 1);
        assert!(report.sites[0].instrument(text, "").is_err());
    }

    #[test]
    fn identity_binds_all_filters_and_the_patch_bytes_but_not_execution_budgets() {
        let scope = |args: &[&str], patch| {
            let options = Options::parse(args.iter().map(Into::into).collect()).unwrap();
            Identity::new(Path::new("project"), [1; 32], &options, patch).scope_sha256
        };
        let prior = scope(
            &["--run", "--workspace", "--in-diff", "one", "--limit", "1"],
            Some([2; 32]),
        );
        let resumed = [
            "--run",
            "--resume",
            "prior.json",
            "--in-diff",
            "two",
            "--timeout",
            "60",
        ];
        assert_eq!(prior, scope(&resumed, Some([2; 32])));
        assert_ne!(prior, scope(&resumed, Some([3; 32])));
        assert_ne!(prior, scope(&["--run"], None));
        let id = "a".repeat(64);
        let base = scope(&["--run"], None);
        for args in [
            &["--run", "--package", "member"][..],
            &["--run", "--file", "src/lib.rs"],
            &["--run", "--lib"],
            &["--run", "--test", "one"],
            &["--run", "--id", &id],
            &["--run", "--action", "fail"],
        ] {
            assert_ne!(base, scope(args, None));
        }
        assert_ne!(
            scope(&["--run", "--id", &id], None),
            scope(&["--run", "--id", &id, "--nth", "1"], None)
        );
    }
}
