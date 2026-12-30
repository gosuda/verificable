//! program::module pools literal hints across a compiled batch. A cache
//! hit must never change the candidates for a remaining function. Group
//! enumerations freely and sample together only with identical hints.
use super::super::{
    Generation, Method, MethodRun, MethodStatus, TestTarget, Tester,
    analyze::{File, Function, Plan},
    generation::{Kind, plan::probes},
    mentions::Mentions,
    types::Pass,
};
use crate::incremental::Key;
use proc_macro2::{TokenStream, TokenTree};
use std::collections::BTreeSet;
use syn::{FnArg, Item, ReturnType, Type};

#[derive(Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Batch<'a> {
    Bypass,
    Enumerate,
    Sample(BTreeSet<&'a str>),
    Separate(&'a str),
}

// The direct runner enumerates at most 2^16 choices. For scalar inputs
// the exact count follows from the signature independently of requires.
#[derive(Clone, Copy)]
pub(super) struct Domain {
    cases: u64,
    bits: Option<u32>,
    probes: u64,
}

impl Domain {
    fn new(plan: &Plan, cases: u64) -> Self {
        let bits = plan.params.iter().try_fold(0u32, |bits, p| {
            if p.pass != Pass::Value {
                return None;
            }
            let width = match p.storage.as_str() {
                "bool" => 1,
                t => match Kind::integer(t)? {
                    Kind::Unsigned(bits) | Kind::Signed(bits) => bits,
                    _ => return None,
                },
            };
            bits.checked_add(width)
        });
        let probes = plan.generation.as_ref().map_or(0, |p| {
            if p.kinds.iter().all(|k| *k == Kind::Other) {
                return 0;
            }
            probes(p.kinds.len()) + p.edges().max(1)
        });
        Self {
            cases,
            bits,
            probes: probes as u64,
        }
    }

    fn enumerates(self) -> bool {
        self.bits.is_some_and(|n| n <= 16)
    }

    pub fn accepts(self, run: &MethodRun) -> bool {
        if run.exhaustive {
            return run.guided == 0
                && run.attempts <= 65536
                && self
                    .bits
                    .is_none_or(|n| n <= 16 && run.attempts == 1 << n && run.duplicates == 0);
        }
        !self.enumerates()
            && (self.cases..=self.cases.max(self.probes)).contains(&run.inputs)
            && run.attempts >= self.probes
            && run.attempts <= self.cases.saturating_mul(20)
    }
}

struct Source<'a> {
    text: &'a str,
    scalar: bool,
    literals: BTreeSet<String>,
    parts: bool,
}

pub(super) struct Inputs<'a> {
    options: Key,
    whole: Key,
    cases: u64,
    items: Vec<Option<Source<'a>>>,
}

impl<'a> Inputs<'a> {
    pub fn new(tester: &Tester, source: &'a str, file: &File, sample: bool) -> Option<Self> {
        if tester.replay.is_some()
            || tester.verifier.keep.is_some()
            || !tester.verifier.reuse_dependencies
        {
            return None;
        }
        // Rust can bind an ordinary reference to a raw or normalized name.
        // Such a definition could be supplied by another target in the
        // batch even though it is absent from this target's kept items.
        if file
            .types
            .values
            .iter()
            .chain(&file.types.declared)
            .chain(file.functions.iter().map(|f| &f.name))
            .any(|name| name.contains("r#") || !name.is_ascii())
        {
            return None;
        }
        let mut options = Key::new();
        options
            .add("pbt/direct/v1")
            .add(tester.seed.to_le_bytes())
            .add(tester.cases.to_le_bytes())
            .add(tester.miri_cases.to_le_bytes())
            .add(tester.edition.as_str())
            .add([u8::from(sample), u8::from(tester.prove)])
            .add(tester.verifier.timeout.as_nanos().to_le_bytes());
        let mut whole = options.clone();
        whole.add("file").add(source);
        options.add("scalar");
        let original = source.get(file.offset..)?;
        let syntax = syn::parse_file(original).ok()?;
        if !syntax.attrs.is_empty() || syntax.items.len() != file.items.len() {
            return None;
        }
        let items = syntax
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let text = original.get(file.items[i].clone())?;
                let tokens: TokenStream = text.parse().ok()?;
                if !closed(&Mentions::new(tokens.clone())) {
                    return None;
                }
                let mut hints = BTreeSet::new();
                literals(tokens, &mut hints);
                Some(Source {
                    text,
                    scalar: scalar(item),
                    literals: hints,
                    parts: !file.parts[i].is_empty(),
                })
            })
            .collect();
        Some(Self {
            options,
            whole,
            cases: tester.cases as u64,
            items,
        })
    }

    pub fn request<'b>(
        &'b self,
        function: &'b Function,
        target: &TestTarget,
    ) -> Option<(Key, Batch<'b>, Domain)> {
        let plan = function.plan.as_ref().ok()?;
        let [run] = target.methods.as_slice() else {
            return None;
        };
        if run.method != Method::Pbt
            || run.status != MethodStatus::Missing
            || run.reason.is_some()
            || plan.overlap.is_some()
            || plan.uses_tokio
            || plan.unsafe_call
            || plan.destructor
            || plan.kept.is_empty()
        {
            return None;
        }

        // This is the same transitive set used to construct the program.
        // Read original bytes, including contracts stripped from file.text.
        let mut key = self.options.clone();
        let mut narrow = true;
        let mut parts = false;
        let mut hints = BTreeSet::new();
        for &i in plan.kept.keys() {
            let item = self.items.get(i)?.as_ref()?;
            narrow &= item.scalar;
            parts |= item.parts;
            hints.extend(item.literals.iter().map(String::as_str));
            key.add(item.text);
        }
        if !narrow {
            key = self.whole.clone();
        }
        key.add(&function.name)
            .add(&plan.bindings)
            .add(format!("{:?}", plan.params))
            .add(format!("{:?}", plan.generation))
            .add(target.generation.map_or("", Generation::as_str))
            .add(target.property)
            .add(format!("{:?}", target.classes))
            .add(run.method.as_str());

        let domain = Domain::new(plan, self.cases);
        let batch = if domain.enumerates() && narrow {
            Batch::Enumerate
        } else if parts {
            // Only some methods of the impl contribute hints.
            Batch::Separate(&function.name)
        } else {
            Batch::Sample(hints)
        };
        Some((key, batch, domain))
    }
}

fn scalar(item: &Item) -> bool {
    let Item::Fn(f) = item else { return false };
    let primitive = |ty: &Type| {
        let Type::Path(t) = ty else { return false };
        t.path
            .get_ident()
            .is_some_and(|id| id == "bool" || Kind::integer(&id.to_string()).is_some())
    };
    f.sig.generics.params.is_empty()
        && f.sig
            .inputs
            .iter()
            .all(|arg| matches!(arg, FnArg::Typed(a) if primitive(&a.ty)))
        && match &f.sig.output {
            ReturnType::Default => true,
            ReturnType::Type(_, ty) => primitive(ty),
        }
}

fn literals(tokens: TokenStream, hints: &mut BTreeSet<String>) {
    for token in tokens {
        match token {
            TokenTree::Group(g) => literals(g.stream(), hints),
            TokenTree::Literal(l) => {
                hints.insert(l.to_string());
            }
            _ => {}
        }
    }
}

// The generated crate admits no dependencies on arbitrary external crates.
// Do not follow aliases or assume a call into std is reproducible.
fn closed(code: &Mentions) -> bool {
    let library = |name: &String| matches!(name.as_str(), "std" | "core");
    let deterministic = |path: &Vec<String>| {
        !path.iter().any(library)
            || matches!(path.as_slice(), [root, module, item] if library(root)
                && matches!((module.as_str(), item.as_str()),
                    ("cmp", "min" | "max") | ("mem", "size_of" | "align_of" | "take" | "replace")))
    };
    code.unknown.is_none()
        && code.imports.is_empty()
        && code.declared.is_empty()
        && code.statics.is_empty()
        && code.crates.is_empty()
        && !code.traits.unsafety
        && !code.traits.conditional
        && !code.traits.futures
        && code.macros.iter().all(|path| {
            matches!(path.as_slice(), [name] if matches!(name.as_str(),
                "assert" | "assert_eq" | "assert_ne" | "debug_assert" | "debug_assert_eq" |
                "debug_assert_ne" | "panic" | "unreachable" | "matches" | "vec"))
        })
        && code.paths.iter().all(deterministic)
        && code.names.iter().all(|name| {
            (!library(name) || code.roots.contains(name))
                && !name.starts_with("verificable_")
                && !matches!(
                    name.as_str(),
                    "alloc" | "tokio" | "crate" | "super" | "extern" | "as" | "cast" | "Drop"
                )
                && !name
                    .split('_')
                    .any(|part| matches!(part, "raw" | "ptr" | "addr"))
        })
}
