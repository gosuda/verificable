//! The public projection. Only typed counters, fixed labels, digests and
//! explicitly supplied public metadata cross the default output boundary.
use super::{INVALID, Result, check, digest, integer, label, list, string};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ops::Index,
};

// Only fixed keys and positions in the native label array are public.
#[derive(Clone, Default, Serialize)]
pub(super) struct Counts(BTreeMap<Cow<'static, str>, u64>);

impl Counts {
    pub fn insert(&mut self, key: &'static str, value: u64) {
        self.0.insert(Cow::Borrowed(key), value);
    }

    pub fn label(&mut self, index: usize, suffix: &'static str, value: u64) {
        self.0
            .insert(format!("label_{index}{suffix}").into(), value);
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Index<&str> for Counts {
    type Output = u64;

    fn index(&self, key: &str) -> &u64 {
        &self.0[key]
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Context {
    #[serde(skip_serializing)]
    report_sha256: Option<String>,
    #[serde(skip_serializing)]
    file: Option<String>,
    #[serde(skip_serializing)]
    source_sha256: Option<String>,
    pub project: Option<String>,
    pub revision: Option<String>,
    pub build_sha256: Option<String>,
    pub requirement: Option<String>,
    pub model: Option<String>,
    pub record: Option<String>,
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    #[serde(default)]
    pub limits: BTreeMap<String, u64>,
}

pub(super) fn sha256(value: &str) -> Result<()> {
    check(
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
    )
}

fn public(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
}

impl Context {
    pub fn new(input: Option<Value>, hash: &str, standalone: bool) -> Result<Self> {
        let Some(input) = input else {
            return Ok(Self::default());
        };
        let ctx: Self = serde_json::from_value(input).map_err(|_| "invalid evidence context")?;
        if ctx.report_sha256.as_deref() != Some(hash) {
            return Err("context does not match the report bytes");
        }
        if !standalone && (ctx.file.is_some() || ctx.source_sha256.is_some() || ctx.model.is_some())
        {
            return Err("file, source and model context require a single file report");
        }
        if let Some(source) = &ctx.source_sha256 {
            sha256(source)?;
        }
        if let Some(build) = &ctx.build_sha256 {
            sha256(build)?;
        }
        check(
            ctx.file
                .as_ref()
                .is_none_or(|s| !s.is_empty() && !s.contains(char::is_control)),
        )?;
        check(
            [
                &ctx.project,
                &ctx.revision,
                &ctx.requirement,
                &ctx.model,
                &ctx.record,
            ]
            .into_iter()
            .flatten()
            .all(|s| public(s)),
        )?;
        check(
            ctx.tools
                .iter()
                .all(|(tool, version)| public(tool) && public(version)),
        )?;
        check(ctx.limits.iter().all(|(name, n)| {
            matches!(
                name.as_str(),
                "cases"
                    | "miri_cases"
                    | "timeout_seconds"
                    | "limit"
                    | "paths"
                    | "steps"
                    | "attempts"
            ) && *n > 0
        }))?;
        Ok(ctx)
    }

    pub fn tool(&mut self, name: &str, version: &str) -> Result<()> {
        check(public(version))?;
        if self
            .tools
            .insert(name.into(), version.into())
            .is_some_and(|old| old != version)
        {
            return Err("conflicting tool versions");
        }
        Ok(())
    }

    pub fn limit(&mut self, name: &str, value: &Value) -> Result<()> {
        if !value.is_null() {
            let n = integer(value)?;
            if n == 0
                || self
                    .limits
                    .insert(name.into(), n)
                    .is_some_and(|old| old != n)
            {
                return Err("invalid or conflicting budget limits");
            }
        }
        Ok(())
    }

    pub fn standalone(&self, edition: &Value) -> Result<Subject> {
        let mut subject = Subject::file(self.file.as_deref(), edition)?;
        subject.source_sha256.clone_from(&self.source_sha256);
        if self.model.is_some() {
            subject.boundary = "model";
        }
        Ok(subject)
    }
}

#[derive(Clone, Serialize)]
pub(super) struct Subject {
    pub file_id: Option<String>,
    pub source_sha256: Option<String>,
    pub target_id: Option<String>,
    pub edition: Option<&'static str>,
    pub line: Option<u64>,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub mode: Option<&'static str>,
    pub boundary: &'static str,
}

impl Subject {
    pub fn new(boundary: &'static str) -> Self {
        Self {
            file_id: None,
            source_sha256: None,
            target_id: None,
            edition: None,
            line: None,
            start: None,
            end: None,
            mode: None,
            boundary,
        }
    }

    pub fn file(file: Option<&str>, edition: &Value) -> Result<Self> {
        let mut subject = Self::new("source");
        subject.file_id = file.map(digest);
        if !edition.is_null() {
            subject.edition = Some(label(edition, &["2018", "2021", "2024"])?);
        }
        Ok(subject)
    }

    pub fn target(&self, target: &Value, mode: &'static str) -> Result<Self> {
        let mut subject = self.clone();
        subject.target_id = Some(digest(string(&target["name"])?));
        subject.mode = Some(mode);
        subject.line = Some(integer(&target["line"])?);
        subject.start = Some(integer(&target["start"])?);
        subject.end = Some(integer(&target["end"])?);
        check(subject.line != Some(0) && subject.start < subject.end)?;
        Ok(subject)
    }
}

#[derive(Serialize)]
pub(super) struct Replay {
    pub mode: &'static str,
    pub schedule_controlled: bool,
    pub decisions: bool,
    pub observations: bool,
    pub available: bool,
    pub reproduced: Option<bool>,
    pub outcome: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct Record {
    pub pointer: String,
    pub method: &'static str,
    pub status: &'static str,
    pub subject: Subject,
    pub reasons: BTreeSet<&'static str>,
    pub assumptions: BTreeSet<&'static str>,
    pub uncovered: BTreeSet<&'static str>,
    pub counts: Counts,
    pub denominators: Counts,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fingerprints: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Counts::is_empty")]
    pub limits: Counts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<Replay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private: Option<Value>,
}

impl Record {
    pub fn new(
        pointer: impl Into<String>,
        method: &'static str,
        status: &'static str,
        subject: Subject,
    ) -> Self {
        let mut row = Self {
            pointer: pointer.into(),
            method,
            status,
            subject,
            reasons: BTreeSet::new(),
            assumptions: BTreeSet::new(),
            uncovered: BTreeSet::new(),
            counts: Counts::default(),
            denominators: Counts::default(),
            fingerprints: BTreeMap::new(),
            limits: Counts::default(),
            exit_code: None,
            target_status: None,
            replay: None,
            private: None,
        };
        if row.subject.boundary == "model" {
            row.uncovered.insert("implementation");
        }
        if row.subject.mode == Some("panic_freedom") {
            row.uncovered.insert("functional_contract");
        }
        row
    }

    pub fn metrics(&mut self, value: &Value, names: &[&'static str]) -> Result<()> {
        for &name in names {
            self.counts.insert(name, integer(&value[name])?);
        }
        Ok(())
    }

    pub fn fingerprint(&mut self, value: &Value, key: &'static str) -> Result<()> {
        let hash = string(&value[key])?;
        sha256(hash)?;
        self.fingerprints.insert(key, hash.into());
        Ok(())
    }

    pub fn ratio(&mut self, name: &'static str, count: u64, total: u64) -> Result<()> {
        check(count <= total)?;
        self.counts.insert(name, count);
        self.denominators.insert(name, total);
        Ok(())
    }

    pub fn diagnostic(&mut self, value: &Value) -> Result<()> {
        if !value.is_null() {
            let kind = label(
                &value["kind"],
                &[
                    "usage",
                    "read",
                    "syntax",
                    "input",
                    "io",
                    "launch",
                    "tool",
                    "evidence",
                    "open_goals",
                    "timeout",
                    "verification",
                    "partial",
                ],
            )?;
            self.reasons.insert(kind);
        }
        Ok(())
    }

    pub fn condition(&mut self, target: &Value) -> Result<()> {
        let requires = target["requires"].as_bool().ok_or(INVALID)?;
        if requires {
            self.assumptions.insert("requires");
            self.uncovered.insert("outside_precondition");
        }
        if !target["precondition"].is_null() {
            let status = label(
                &target["precondition"]["status"],
                &["absent", "witness", "unknown", "impossible", "panics"],
            )?;
            check(requires == (status != "absent"))?;
            if status == "witness" {
                let inputs = list(&target["precondition"]["inputs"])?;
                check(
                    !inputs.is_empty()
                        && inputs
                            .iter()
                            .all(|input| input["name"].is_string() && input["value"].is_string()),
                )?;
            }
            if status != "absent" {
                self.reasons.insert(status);
            }
        }
        Ok(())
    }
}
