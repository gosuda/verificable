//! Only a complete suite of hits can skip Cargo's build and libtest listing.
//! Every stored result followed confirmation of the entire declaration set.
use super::{Error, Options, PathBuf, Runner, Suite, TestTarget, Tester, Value};
use crate::{
    incremental::{self, Entry, Key, Method},
    process::cargo_home,
    settings,
};
use proc_macro2::TokenStream;
use std::{collections::BTreeMap, fs::File, io::BufReader, time::Instant};
use syn::{Expr, parse::Parser};

pub(in crate::testing::project) struct Snapshot {
    root: PathBuf,
    digest: [u8; 32],
}

impl Snapshot {
    fn current(&self) -> bool {
        incremental::registered_workspace(&self.root) == Some(self.digest)
    }
}

pub(in crate::testing::project) fn snapshot(
    runner: &Runner<'_>,
    suites: &[Suite],
    tester: &Tester,
    options: &Options,
) -> Option<Snapshot> {
    if !incremental::active()
        || options.replay.is_some()
        || tester.replay.is_some()
        || tester.verifier.keep.is_some()
        || !tester.verifier.reuse_dependencies
        || !suites.iter().any(|s| s.eligible(options))
    {
        return None;
    }
    settings::check_parents(runner.dir, cargo_home().as_deref()).ok()?;
    // Use the root from this discovery, even when invoked in a member with
    // its own (unused) Cargo.lock. Never guess from the nearest lockfile.
    #[derive(serde::Deserialize)]
    struct Metadata {
        workspace_root: PathBuf,
    }
    let file = File::open(runner.dir.join("metadata.json")).ok()?;
    let root = serde_json::from_reader::<_, Metadata>(BufReader::new(file))
        .ok()?
        .workspace_root;
    if !root.is_absolute() || suites.iter().any(|s| !s.path.starts_with(&root)) {
        return None;
    }
    let digest = incremental::registered_workspace(&root)?;
    Some(Snapshot { root, digest })
}

pub(super) struct Inputs {
    key: Key,
    seeds: BTreeMap<String, u64>,
}

impl Inputs {
    pub(super) fn new(package: &Value, source: &str) -> Option<Self> {
        if !incremental::active() {
            return None;
        }
        // Cargo's package ID, targets and local dependency paths contain
        // the absolute checkout path. Discovery checks the current target
        // every time. The snapshot binds the actual manifests, lockfile,
        // sources and local dependencies, including any literal paths.
        let mut key = Key::new();
        key.add("registered-dst-v2")
            .add(package["name"].as_str()?)
            .add(package["version"].as_str()?)
            .add(source);
        Some(Self {
            key,
            seeds: BTreeMap::new(),
        })
    }

    pub(super) fn register(&mut self, name: &str, args: TokenStream) {
        let parse = |input: syn::parse::ParseStream<'_>| {
            input.parse::<syn::Token![,]>()?;
            let cases = input.parse::<Expr>()?;
            input.parse::<TokenStream>()?;
            Ok(cases)
        };
        if let Ok(cases) = parse.parse2(args)
            && let Some(seed) = declared_seed(&cases)
        {
            self.seeds.insert(name.to_owned(), seed);
        }
    }
}

// The receipt reports the resolved number, not whether it came from
// Seed::Random. Opaque builders need a literal seed or a CLI override.
fn declared_seed(cases: &Expr) -> Option<u64> {
    match cases {
        Expr::MethodCall(call) if call.method == "requires" => declared_seed(&call.receiver),
        Expr::MethodCall(call) if call.method == "seed" || call.method == "with" => {
            declared_seed(call.args.first()?)
        }
        Expr::Struct(config) if config.path.segments.last()?.ident == "Config" => {
            let seed = config
                .fields
                .iter()
                .find(|f| matches!(&f.member, syn::Member::Named(name) if name == "seed"));
            declared_seed(seed.map(|f| &f.expr).or(config.rest.as_deref())?)
        }
        Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(n),
            ..
        }) => n.base10_parse().ok(),
        Expr::Path(path) if path.path.segments.last()?.ident == "Default" => Some(0),
        Expr::Macro(m) if m.mac.path.segments.last()?.ident == "requires" => Some(0),
        Expr::Call(call) => {
            let Expr::Path(path) = &*call.func else {
                return None;
            };
            let mut parts = path.path.segments.iter().rev();
            let method = &parts.next()?.ident;
            let ty = &parts.next()?.ident;
            match (ty.to_string().as_str(), method.to_string().as_str()) {
                ("Cases", "any" | "fixed" | "generate")
                | ("Config", "single" | "default")
                | ("Default", "default") => Some(0),
                ("Seed", "Fixed") => declared_seed(call.args.first()?),
                _ => None,
            }
        }
        _ => None,
    }
}

#[test]
fn only_known_seed_policies_can_use_an_implicit_seed() {
    let seed = |expr| declared_seed(&syn::parse_str(expr).unwrap());
    assert_eq!(seed("Cases::fixed([1])"), Some(0));
    assert_eq!(seed("v::requires!(|n: u8| n > 0).seed(42)"), Some(42));
    assert_eq!(seed("Cases::any::<u8>().requires(ok)"), Some(0));
    assert_eq!(
        seed("inputs().with(Config { cases: 3, ..Config::default() })"),
        Some(0)
    );
    assert_eq!(seed("inputs().seed(Seed::Fixed(7))"), Some(7));
    for expr in [
        "inputs()",
        "Cases::any::<u8>().seed(Seed::Random)",
        "inputs().seed(1).with(Config { seed: random(), ..Config::default() })",
        "inputs().with(Config { attempts: 4, ..unknown() })",
    ] {
        assert_eq!(seed(expr), None);
    }
}

struct Unit {
    entry: Entry,
    seed: Option<u64>,
    hit: Option<TestTarget>,
}

#[derive(Default)]
pub(super) struct Cache<'a> {
    snapshot: Option<&'a Snapshot>,
    units: Vec<Unit>,
    cases: Option<usize>,
}

impl Suite {
    fn seed(&self, target: &TestTarget, options: &Options) -> Option<u64> {
        if !matches!(target.property, "model" | "threads" | "sim") {
            return None;
        }
        options
            .seed
            .or_else(|| self.inputs.as_ref()?.seeds.get(&target.name).copied())
    }

    fn eligible(&self, options: &Options) -> bool {
        self.declared
            .iter()
            .flatten()
            .any(|t| self.seed(t, options).is_some())
    }

    pub(super) fn lookup<'a>(
        &self,
        snapshot: Option<&'a Snapshot>,
        tester: &Tester,
        options: &Options,
        targets: &[TestTarget],
    ) -> Cache<'a> {
        let Some(inputs) = &self.inputs else {
            return Cache::default();
        };
        let snapshot = snapshot
            .filter(|s| targets.iter().any(|t| self.seed(t, options).is_some()) && s.current());
        let base = snapshot.and_then(|s| {
            let manifest = self.manifest.strip_prefix(&s.root).ok()?;
            let mut key = inputs.key.clone();
            key.add(s.digest)
                .add(manifest.as_os_str().as_encoded_bytes())
                .add(self.edition.as_str())
                .add(tester.edition.as_str())
                .add(tester.seed.to_le_bytes())
                .add(tester.cases.to_le_bytes())
                .add(tester.miri_cases.to_le_bytes())
                .add([u8::from(tester.prove)])
                .add(tester.verifier.timeout.as_nanos().to_le_bytes())
                .add(serde_json::json!([options.seed, options.cases]).to_string());
            Some(key)
        });
        let units = targets
            .iter()
            .map(|target| {
                let seed = base.as_ref().and_then(|_| self.seed(target, options));
                let key = seed.zip(base.as_ref()).map(|(seed, base)| {
                    let mut key = base.clone();
                    key.add(&target.name)
                        .add(target.property)
                        .add(seed.to_le_bytes());
                    key
                });
                let name = format!("{}::{}", self.package, target.name);
                let mut entry = Entry::new(Method::Dst, &name, key);
                let hit = seed.and_then(|seed| {
                    entry.lookup(|event| self.restore(target, options, seed, event))
                });
                Unit { entry, seed, hit }
            })
            .collect();
        Cache {
            snapshot,
            units,
            cases: options.cases,
        }
    }
}

impl Cache<'_> {
    pub(super) fn complete(&self) -> bool {
        !self.units.is_empty() && self.units.iter().all(|u| u.hit.is_some())
    }

    pub(super) fn reused(&self, index: usize) -> bool {
        self.units.get(index).is_some_and(|u| u.hit.is_some())
    }

    pub(super) fn finish(
        self,
        targets: &mut [TestTarget],
        start: Instant,
        tester: &Tester,
    ) -> Result<(), Error> {
        let Some(snapshot) = self.snapshot else {
            return Ok(());
        };
        if !snapshot.current() {
            if self.units.iter().any(|u| u.hit.is_some()) {
                return Err(Error::Evidence(
                    "workspace changed during DST checks".into(),
                ));
            }
            return Ok(());
        }
        if start.elapsed() >= tester.verifier.timeout {
            return Err(Error::Timeout("project"));
        }
        for (target, unit) in targets.iter_mut().zip(self.units) {
            if let Some(hit) = unit.hit {
                *target = hit;
            } else if let Some(seed) = unit.seed
                && let Some(event) = super::receipt::payload(target, seed, self.cases)
            {
                unit.entry.store(&event);
            }
        }
        Ok(())
    }
}
