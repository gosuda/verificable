//! A direct test depends on its retained definitions and, when sampling,
//! the literal hints supplied by the whole direct program.
use super::super::{
    Generation, Method, MethodRun, MethodStatus, TestTarget, Tester,
    analyze::{File, Function, Plan},
    corpus::examples::Binding,
    generation::{Kind, plan::probes},
    mentions::Mentions,
    program::Hints,
    types::{Pass, Types},
};
use crate::incremental::Key;
use syn::{FnArg, Item, ReturnType, Type};

// Even a primitive spelling can refer to a user type such as `type i32 = String`.
fn width(name: &str, types: &Types) -> Option<u32> {
    if types.declared.contains(name) || types.imports.contains_key(name) {
        return None;
    }
    if name == "bool" {
        return Some(1);
    }
    match Kind::integer(name)? {
        Kind::Unsigned(bits) | Kind::Signed(bits) => Some(bits),
        _ => None,
    }
}

// The direct runner enumerates at most 2^16 choices. For scalar inputs
// the exact count follows from the signature independently of requires.
#[derive(Clone, Copy)]
pub(super) struct Domain {
    cases: u64,
    bits: Option<u32>,
    probes: u64,
    examples: Binding,
}

impl Domain {
    fn new(plan: &Plan, cases: u64, types: &Types, examples: Binding) -> Self {
        let bits = plan.params.iter().try_fold(0u32, |bits, p| {
            if p.pass != Pass::Value {
                return None;
            }
            bits.checked_add(width(&p.storage, types)?)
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
            examples,
        }
    }

    fn enumerates(self) -> bool {
        self.bits.is_some_and(|n| n <= 16)
    }

    pub fn accepts(self, run: &MethodRun) -> bool {
        if !self.examples.valid() {
            return false;
        }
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
}

pub(super) struct Inputs<'a> {
    options: Key,
    whole: Key,
    cases: u64,
    types: &'a Types,
    items: Vec<Option<Source<'a>>>,
}

impl<'a> Inputs<'a> {
    pub fn new(tester: &Tester, source: &'a str, file: &'a File, sample: bool) -> Option<Self> {
        if tester.replay.is_some()
            || tester.coverage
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
                if !closed(&Mentions::new(text.parse().ok()?)) {
                    return None;
                }
                Some(Source {
                    text,
                    scalar: scalar(item, &file.types),
                })
            })
            .collect();
        Some(Self {
            options,
            whole,
            cases: tester.cases as u64,
            types: &file.types,
            items,
        })
    }

    pub fn request(
        &self,
        function: &Function,
        target: &TestTarget,
        hints: &Hints,
    ) -> Option<(Key, Domain)> {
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
        for &i in plan.kept.keys() {
            let item = self.items.get(i)?.as_ref()?;
            narrow &= item.scalar;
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

        let examples = Binding::attach(&target.name, &mut key)?;
        let domain = Domain::new(plan, self.cases, self.types, examples);
        // Enumeration never consults the sampler. Integer and boolean
        // arguments cannot draw from the text table.
        if !domain.enumerates() {
            key.add("sample").add(format!("{:?}", hints.numbers));
            if domain.bits.is_none() {
                key.add(format!("{:?}", hints.texts));
            }
        }
        Some((key, domain))
    }
}

fn scalar(item: &Item, types: &Types) -> bool {
    let Item::Fn(f) = item else { return false };
    let primitive = |ty: &Type| {
        let Type::Path(t) = ty else { return false };
        t.path
            .get_ident()
            .is_some_and(|id| width(&id.to_string(), types).is_some())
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
