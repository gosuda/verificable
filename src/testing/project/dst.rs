//! The convention is an opt-in by path AND declaration. Never invoke a whole
//! Cargo test suite. Match source, Cargo target, libtest list and each result.
mod build;
mod cache;
mod receipt;

use super::modules;
use crate::{
    Error, Scope,
    process::Runner,
    testing::{
        Edition, Method, MethodRun, MethodStatus, Status, TestReport, TestTarget, Tester,
        dst::{Options, Replay},
    },
};
pub(super) use cache::snapshot;
use proc_macro2::TokenTree;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};
use syn::spanned::Spanned;

const NAME: &str = "verificable_dst";
const SOURCE: &str = "tests/verificable_dst.rs";
const SUFFIX: &str = "::__verificable_dst";

pub(super) struct Suite {
    pub package: String,
    pub path: PathBuf,
    manifest: PathBuf,
    id: String,
    edition: Edition,
    declared: Result<Vec<TestTarget>, Error>,
    inputs: Option<cache::Inputs>,
}

fn input(reason: &str) -> Error {
    Error::Input(format!("{SOURCE}: {reason}"))
}

fn missing() -> Error {
    Error::Evidence("could not confirm the DST test target or its results".into())
}

fn declarations(
    package: &Value,
    manifest: &Path,
    path: &Path,
    inputs: &mut Option<cache::Inputs>,
) -> Result<Vec<TestTarget>, Error> {
    let targets = package["targets"].as_array().ok_or_else(missing)?;
    let mut tests = targets.iter().filter(|t| {
        t["src_path"]
            .as_str()
            .is_some_and(|src| Path::new(src) == path)
            || t["name"] == NAME && t["kind"][0] == "test"
    });
    let target = tests.next().ok_or_else(|| {
        input("enable Cargo test discovery or declare the test target explicitly")
    })?;
    if target["name"] != NAME
        || target["kind"][0] != "test"
        || target["src_path"].as_str().map(Path::new) != Some(path)
        || target["edition"] != package["edition"]
        || target["test"] != true
        || target["required-features"]
            .as_array()
            .is_some_and(|fs| !fs.is_empty())
        || tests.next().is_some()
        || !fs::symlink_metadata(path.parent().ok_or_else(missing)?)?.is_dir()
        || !fs::symlink_metadata(path)?.is_file()
    {
        return Err(input(
            "expected one unconditional verificable_dst integration test in the package edition",
        ));
    }
    // Cargo metadata omits harness=false. A custom main can ignore every test.
    let manifest = fs::read_to_string(manifest)?
        .parse::<toml::Table>()
        .map_err(|_| input("cannot inspect the Cargo test harness"))?;
    for test in manifest
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
    {
        if test.get("name").and_then(toml::Value::as_str) == Some(NAME)
            && test.get("harness").and_then(toml::Value::as_bool) == Some(false)
        {
            return Err(input("the Cargo test harness must be enabled"));
        }
    }
    let source = modules::read(path)?;
    let file = syn::parse_file(&source)?;
    *inputs = cache::Inputs::new(package, &source);
    let conditional = |attr: &syn::Attribute| {
        ["cfg", "cfg_attr", "ignore", "should_panic"]
            .iter()
            .any(|key| attr.path().is_ident(key))
    };
    let mut names = BTreeSet::new();
    let mut scenarios = Vec::new();
    for item in &file.items {
        let syn::Item::Macro(item) = item else {
            continue;
        };
        if item
            .mac
            .path
            .segments
            .last()
            .is_none_or(|s| s.ident != "dst_test")
        {
            continue;
        }
        let mut tokens = item.mac.tokens.clone().into_iter();
        let (
            Some(TokenTree::Ident(name)),
            Some(TokenTree::Punct(comma)),
            Some(TokenTree::Ident(engine)),
        ) = (tokens.next(), tokens.next(), tokens.next())
        else {
            return Err(input("expected dst_test!(name, engine, ...)"));
        };
        let name = name.to_string();
        let property = match engine.to_string().as_str() {
            "model" => "model",
            "threads" => "threads",
            "tokio" => "tokio",
            "turmoil" => "turmoil",
            "sim" => "sim",
            _ => return Err(input("expected model, threads, tokio, turmoil or sim")),
        };
        let (method, scope) = match property {
            "tokio" => (Method::Pbt, "async property on a real Tokio runtime"),
            "turmoil" => (
                Method::Dst,
                "seeded Tokio hosts with simulated I/O and input-only retries",
            ),
            _ => (Method::Dst, "explicit deterministic simulation"),
        };
        if comma.as_char() != ','
            || name.starts_with("r#")
            || !names.insert(name.clone())
            || file.attrs.iter().chain(&item.attrs).any(conditional)
        {
            return Err(input(
                "use unconditional dst_test! declarations with unique simple names",
            ));
        }
        let offset = source.len() - source.trim_start_matches('\u{feff}').len();
        let span = item.span();
        if !crate::testing::dst::input_only(property)
            && let Some(inputs) = inputs
        {
            inputs.register(&name, tokens.collect());
        }
        scenarios.push(TestTarget {
            name,
            line: span.start().line,
            start: span.byte_range().start + offset,
            end: span.byte_range().end + offset,
            status: Status::Incomplete,
            property,
            classes: vec![],
            requires: false,
            generation: None,
            max_length: None,
            precondition: None,
            outside_proof: Some(scope.into()),
            methods: vec![MethodRun::new(method)],
            failure: None,
            reason: None,
            uses: vec![],
            notes: vec![],
            dst: None,
            code_coverage: None,
        });
    }
    if scenarios.is_empty() {
        return Err(input("no top-level dst_test! scenarios"));
    }
    Ok(scenarios)
}

impl Suite {
    // Reuse the same source declaration, Cargo artifact and libtest checks
    // for every case of a single explicitly selected regression target.
    pub(super) fn corpus_command(
        mut self,
        runner: &Runner<'_>,
        name: &str,
        engine: &str,
        edition: &str,
    ) -> Result<Option<impl Fn(&Path) -> std::process::Command + use<>>, Error> {
        let declared = std::mem::replace(&mut self.declared, Ok(Vec::new()))?;
        if self.edition.as_str() != edition
            || !declared
                .iter()
                .any(|t| t.name == name && t.property == engine)
        {
            return Ok(None);
        }
        let executable = self.build(runner)?;
        self.confirm(
            runner,
            &executable,
            &declared.into_iter().map(|t| t.name).collect(),
        )?;
        let test = format!("{name}{SUFFIX}");
        let threads = engine == "threads";
        Ok(Some(move |dir: &Path| {
            let mut cmd = build::subject(&executable, dir, threads);
            cmd.args(["--exact", &test, "--nocapture"]);
            cmd
        }))
    }

    pub(super) fn discover(package: &Value, edition: Edition) -> Result<Option<Self>, Error> {
        let field = |key: &str| package[key].as_str().ok_or_else(missing);
        let manifest = PathBuf::from(field("manifest_path")?);
        let path = manifest.parent().ok_or_else(missing)?.join(SOURCE);
        let mut inputs = None;
        let declared = match fs::symlink_metadata(&path) {
            Ok(_) => declarations(package, &manifest, &path, &mut inputs),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Cargo can describe a missing file in an explicit [[test]].
                let targets = package["targets"].as_array().ok_or_else(missing)?;
                if !targets
                    .iter()
                    .any(|t| t["src_path"].as_str().map(Path::new) == Some(&path))
                {
                    return Ok(None);
                }
                Err(input("missing source for a declared Cargo test target"))
            }
            Err(e) => Err(input(&format!("could not inspect the test source: {e}"))),
        };
        Ok(Some(Self {
            package: field("name")?.into(),
            id: field("id")?.into(),
            edition,
            declared,
            inputs,
            manifest,
            path,
        }))
    }

    pub(super) fn run(
        mut self,
        tester: &Tester,
        start: Instant,
        options: &Options,
        replay: Option<&Replay>,
        snapshot: Option<&cache::Snapshot>,
    ) -> TestReport {
        let mut report = TestReport {
            scope: Scope::File,
            seed: replay.map_or(tester.seed, |r| r.seed),
            edition: self.edition,
            targets: Vec::new(),
            error: None,
            file_verified: false,
            code_coverage: None,
        };
        let declared = std::mem::replace(&mut self.declared, Ok(Vec::new()));
        let run = || {
            report.targets = declared?;
            let all: BTreeSet<_> = report.targets.iter().map(|t| t.name.clone()).collect();
            if let Some(record) = replay {
                report
                    .targets
                    .retain(|t| t.name == record.name && t.property == record.engine);
                if report.targets.len() != 1 {
                    return Err(input("the recorded scenario is missing or has changed"));
                }
            }
            let cache = self.lookup(snapshot, tester, options, &report.targets);
            if !cache.complete() {
                tester.verifier.workspace(start, |runner| {
                    let executable = self.build(runner)?;
                    self.confirm(runner, &executable, &all)?;
                    for (i, target) in report.targets.iter_mut().enumerate() {
                        if cache.reused(i) {
                            continue;
                        }
                        if let Err(error) = self.execute(runner, &executable, i, target, options) {
                            if matches!(error, Error::Timeout(_)) {
                                return Err(error);
                            }
                            target.reason = Some(error.to_string());
                            if report
                                .error
                                .as_ref()
                                .is_none_or(|e| matches!(e, Error::Input(_)))
                            {
                                report.error = Some(error);
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            cache.finish(&mut report.targets, start, tester)
        };
        if let Err(error) = run() {
            report.error = Some(error);
        }
        let mut seeds = report.targets.iter().filter_map(TestTarget::dst_seed);
        if let Some(seed) = seeds.next()
            && seeds.all(|other| other == seed)
        {
            report.seed = seed;
        }
        if start.elapsed() >= tester.verifier.timeout && report.exit_code() != 124 {
            report.error = Some(Error::Timeout("project"));
        }
        if report.exit_code() == 124 {
            for t in &mut report.targets {
                if t.dst.is_none() {
                    t.status = Status::TimedOut;
                    t.methods[0].status = MethodStatus::TimedOut;
                }
            }
        }
        report
    }
}
