//! Write the test program: the needed part of the user's file, one checker
//! per function and the shared runtime.
use super::{
    Class, Edition,
    analyze::{self, File, Function, Piece, Plan},
    asynchronous, calls, contract, names,
    objects::Objects,
    types::{Param, Pass},
};
use crate::{
    Error, dependencies,
    process::{Runner, cargo_home},
    project::check_dependencies,
    settings::check_parents,
};
use proc_macro2::{TokenStream, TokenTree};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

const NAME: &str = "verificable-subject";
const LOCAL: [&str; 4] = [
    NAME,
    "verificable-runtime",
    "verificable-std",
    "verificable-tokio",
];

/// How the generated program runs a function.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Flavor {
    /// Call it once per input.
    Direct,
    /// Run overlapping calls of an `async fn` in controlled orders.
    Shuttle,
    /// Run an `async fn` with the original std types, which Miri can do.
    Plain,
    /// One call per input on a real Tokio runtime, without a scheduler.
    Tokio,
}

impl Flavor {
    /// Below the private directory. Each program is a workspace of its own,
    /// so a failed download only affects the functions that need it.
    pub fn directory(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Shuttle => "shuttle",
            Self::Plain => "plain",
            Self::Tokio => "tokio",
        }
    }
}

const PROFILE: &str = "
[workspace]

[profile.dev]
overflow-checks = true
debug-assertions = true
panic = \"unwind\"
debug = 0
";

fn manifest(name: &str, edition: Edition, dependencies: &[&str]) -> String {
    let dependencies: String = dependencies.iter().map(|d| format!("{d}\n")).collect();
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"{edition}\"\npublish = false\n\n\
         [dependencies]\n{dependencies}"
    )
}

/// Pins shuttle and everything below it with checksums.
const SHUTTLE: &str = include_str!("harness/shuttle.lock");
const TOKIO: &str = include_str!("harness/tokio.lock");
const PLAIN: &str = r#"version = 4

[[package]]
name = "verificable-runtime"
version = "0.0.0"

[[package]]
name = "verificable-std"
version = "0.0.0"
dependencies = [
 "verificable-runtime",
]

[[package]]
name = "verificable-subject"
version = "0.0.0"
dependencies = [
 "verificable-runtime",
 "verificable-std",
 "verificable-tokio",
]

[[package]]
name = "verificable-tokio"
version = "0.0.0"
dependencies = [
 "verificable-runtime",
]
"#;
const DIRECT: &str = r#"version = 4

[[package]]
name = "verificable-runtime"
version = "0.0.0"

[[package]]
name = "verificable-std"
version = "0.0.0"

[[package]]
name = "verificable-subject"
version = "0.0.0"
dependencies = [
 "verificable-runtime",
 "verificable-std",
]
"#;

/// Literals often sit next to the inputs where behavior changes.
fn literals(stream: TokenStream, numbers: &mut BTreeSet<u64>, texts: &mut BTreeSet<String>) {
    for token in stream {
        match token {
            TokenTree::Group(g) => literals(g.stream(), numbers, texts),
            TokenTree::Literal(l) => match syn::Lit::new(l) {
                syn::Lit::Int(n) => numbers.extend(n.base10_parse::<u64>()),
                syn::Lit::Byte(b) => drop(numbers.insert(b.value().into())),
                syn::Lit::Char(c) => drop(texts.insert(c.value().to_string())),
                syn::Lit::Str(s) if s.value().len() <= 64 => drop(texts.insert(s.value())),
                _ => {}
            },
            _ => {}
        }
    }
}

/// The objects in a stored tuple, and the selection behind the last of them.
struct Stored<'a> {
    params: &'a [Param],
    objects: &'a Objects,
    tuple: &'static str,
}

impl Stored<'_> {
    fn selection(&self) -> String {
        format!("{}.{}", self.tuple, self.params.len())
    }

    /// The object of argument `i`, as a call or a contract sees it.
    fn place(&self, i: usize) -> String {
        let object = |i: usize| format!("{}.{i}", self.tuple);
        let place = self.objects.place(i, &self.selection(), &object);
        format!("{place}{}", self.params[i].view)
    }

    /// Statements that turn the stored `Arc` arguments into the ones of a
    /// call. Only the clones that the caller keeps are left.
    fn clones(&self) -> String {
        let all = 0..self.params.len();
        let kept = all.filter_map(|i| Some((i, self.objects.keeps(i, &self.selection())?)));
        let kept: Vec<_> = kept.collect();
        let mut out = String::new();
        for (i, _) in &kept {
            let place = self.place(*i);
            let _ = writeln!(out, "let verificable_arc_{i} = {place}.clone();");
        }
        for (i, kept) in &kept {
            let tuple = self.tuple;
            let _ = writeln!(
                out,
                "let verificable_kept_{i} = {kept}.then_some({tuple}.{i});"
            );
        }
        out
    }
}

fn local(param: &Param) -> String {
    match param.name.as_str() {
        "self" => "verificable_self".into(),
        name => name.into(),
    }
}

/// Bind the contract's names. They refer to the initial state, rebuilt from
/// the same choices. A shared argument that cannot change is the object that
/// the function saw, so its address can be compared with the result.
pub(super) fn bindings(params: &[Param], objects: &Objects, post: bool) -> String {
    let stored = |tuple| Stored {
        params,
        objects,
        tuple,
    };
    let (old, live) = (stored("verificable_old"), stored("verificable_live"));
    let mut out = String::from("let verificable_old = verificable_again();\n");
    out.push_str(&old.clones());
    for (i, param) in params.iter().enumerate() {
        let name = local(param);
        let value = match param.pass {
            Pass::Counted => format!("{}.clone()", old.place(i)),
            Pass::Value if param.counted => format!("verificable_arc_{i}"),
            Pass::Value => format!("verificable_old.{i}"),
            Pass::Shared if post && !param.changes => format!("&{}", live.place(i)),
            _ => format!("&{}", old.place(i)),
        };
        let _ = writeln!(out, "let {name} = {value};");
        if post && param.settles() {
            let place = live.place(i);
            let _ = writeln!(out, "let verificable_final_{} = &{place};", param.name);
        }
    }
    out
}

/// Both single-file and differential tests draw and display the same inputs.
pub(super) fn inputs(index: usize, name: &str, plan: &Plan, objects: &Objects) -> String {
    let types = plan.params.iter().map(|p| format!("{}, ", p.storage));
    let types = types.collect::<String>() + &objects.kind();
    let build: String = (0..plan.params.len())
        .map(|i| objects.argument(i) + ", ")
        .collect();
    let build = build + &objects.build();
    let shown: String = plan
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            format!(
                "({:?}.into(), crate::rt::Arb::show(&mut verificable_args.{i})), ",
                p.name
            )
        })
        .collect();
    // Nothing records an input that is only built, so its destructor must not
    // end the program here.
    let forget = match plan.destructor {
        true => "::std::mem::forget(verificable_args);\n",
        false => "",
    };
    format!(
        "type Args{index} = ({types});\n\
         fn make_{index}(s: &mut crate::choices::Source) -> Args{index} {{ ({build}) }}\n\
         pub fn input_{index}(s: &mut crate::choices::Source) -> crate::rt::Input {{\n\
         let mut verificable_args = make_{index}(s);\nlet mut verificable_input = ::std::vec![{shown}];\n\
         {}{forget}verificable_input\n}}\n",
        objects.show(
            name,
            &plan.params,
            &format!("verificable_args.{}", plan.params.len()),
            "verificable_input"
        ),
    )
}

/// Setup for shared objects, followed by the call using the live arguments.
pub(super) fn invocation(name: &str, plan: &Plan, objects: &Objects) -> (String, String) {
    let live = Stored {
        params: &plan.params,
        objects,
        tuple: "verificable_live",
    };
    let arguments: Vec<_> = plan
        .params
        .iter()
        .enumerate()
        .map(|(i, param)| match param.pass {
            Pass::Value if param.counted => format!("verificable_arc_{i}"),
            Pass::Value => live.place(i),
            Pass::Counted => format!("{}.clone()", live.place(i)),
            Pass::Shared => format!("&{}", live.place(i)),
            Pass::Mutable => format!("&mut {}", live.place(i)),
        })
        .collect();
    let mut call = format!("super::{name}({})", arguments.join(", "));
    if plan.unsafe_call {
        call = format!("unsafe {{ {call} }}");
    }
    (live.clones(), call)
}

fn checker(index: usize, name: &str, plan: &Plan, check_calls: bool) -> Result<String, String> {
    let tokio = plan.real_tokio();
    if plan.overlap.is_some() && !tokio {
        return asynchronous::checker(index, name, plan);
    }
    let owner = plan.owner.as_deref();
    let objects = Objects::new(&plan.params, true);
    let mut out = inputs(index, name, plan, &objects);
    let fail = |kind: &str, message: &str, result: &str| {
        format!(
            "return crate::rt::Verdict::Fail(crate::rt::Failure {{ kind: {kind:?}, message: {message}, \
             input: input_{index}(&mut crate::choices::Source::replay(verificable_choices.clone())), \
             result: {result}, order: ::std::vec::Vec::new(), call: ::std::option::Option::None }})"
        )
    };
    let _ = write!(
        out,
        "pub fn run_{index}(s: &mut crate::choices::Source) -> crate::rt::Verdict {{\n\
         use crate::rt::NoDebug as _;\n\
         let mut verificable_live = make_{index}(s);\n\
         let verificable_choices = s.choices();\n\
         let verificable_again = || make_{index}(&mut crate::choices::Source::replay(verificable_choices.clone()));\n{}",
        plan.bindings
    );
    if tokio {
        out.push_str(
            "match ::verificable_runtime::flavor::run(|verificable_runtime| {\n\
             let mut verificable_live = verificable_live;\n",
        );
    }
    if let Some(requires) = &plan.contracts.requires {
        let condition = contract::rewrite(requires.clone(), &plan.params, owner, false)?;
        if check_calls {
            out.push_str(calls::GUARD_LINTS);
        }
        let _ = write!(
            out,
            "match crate::rt::guard(|| -> bool {{\n{}{condition}\n}}) {{\n\
             ::std::result::Result::Ok(true) => {{}}\n\
             ::std::result::Result::Ok(false) => return crate::rt::Verdict::Filtered,\n\
             ::std::result::Result::Err(e) => {},\n}}\n",
            bindings(&plan.params, &objects, false),
            fail("requires_panicked", "e", "::std::option::Option::None"),
        );
    }
    let (clones, mut call) = invocation(name, plan, &objects);
    if tokio {
        call = format!("verificable_runtime.block_on({call})");
    }
    if plan.contracts.invariant.is_some() {
        // The controlled checker drops the return value before it checks
        // the invariant. Do the same even when an ensures pattern such as
        // `_` leaves the value (and possibly a lock guard) in place.
        out.push_str("{\n");
    }
    let (guard, panicked) = if check_calls {
        (
            "body",
            format!(
                "{{ let mut failure = e; failure.input = input_{index}(&mut crate::choices::Source::replay(verificable_choices.clone())); \
             return crate::rt::Verdict::Fail(failure); }}"
            ),
        )
    } else {
        (
            "guard",
            fail("function_panicked", "e", "::std::option::Option::None"),
        )
    };
    let _ = write!(
        out,
        "{}let verificable_result = match crate::rt::{guard}(|| {call}) {{\n\
         ::std::result::Result::Ok(value) => value,\n\
         ::std::result::Result::Err(e) => {panicked},\n}};\n",
        clones,
    );
    if let Some((pattern, body)) = &plan.contracts.ensures {
        let condition = contract::rewrite(body.clone(), &plan.params, owner, true)?;
        let none = "::std::result::Result::Err";
        let _ = write!(
            out,
            "let verificable_shown = crate::rt::guard(|| crate::rt::Shown(&verificable_result).text())\
             .unwrap_or(::std::option::Option::None);\n\
             match crate::rt::guard(|| -> bool {{\n{}let {pattern} = verificable_result;\n{condition}\n}}) {{\n\
             ::std::result::Result::Ok(true) => {{}}\n\
             ::std::result::Result::Ok(false) => {},\n\
             {none}(e) => {},\n}}\n",
            bindings(&plan.params, &objects, true),
            fail(
                "ensures_violated",
                "::std::string::String::new()",
                "verificable_shown"
            ),
            fail("ensures_panicked", "e", "verificable_shown"),
        );
    }
    if let Some(invariant) = &plan.contracts.invariant {
        // The invariant applies after normal completion too. No cancellation
        // point is selected or credited on the real runtime.
        let bind = |tuple| {
            let stored = Stored {
                tuple,
                params: &plan.params,
                objects: &objects,
            };
            plan.params
                .iter()
                .enumerate()
                .filter(|(_, p)| p.pass != Pass::Value)
                .map(|(i, p)| format!("let {} = &{};\n", local(p), stored.place(i)))
                .collect::<String>()
        };
        let old = bind("verificable_old");
        let condition = contract::rewrite_invariant(invariant.clone(), &plan.params, owner, &old)?;
        out.push_str("}\n");
        let _ = write!(
            out,
            "match crate::rt::guard(|| -> bool {{\n\
             let verificable_old = verificable_again();\n{}{condition}\n}}) {{\n\
             ::std::result::Result::Ok(true) => {{}}\n\
             ::std::result::Result::Ok(false) => {},\n\
             ::std::result::Result::Err(e) => {},\n}}\n",
            bind("verificable_live"),
            fail(
                "invariant_violated",
                "::std::string::String::new()",
                "::std::option::Option::None"
            ),
            fail("invariant_panicked", "e", "::std::option::Option::None"),
        );
    }
    out.push_str("crate::rt::Verdict::Pass(crate::rt::Observed::default())\n");
    if tokio {
        let _ = write!(
            out,
            "}}) {{\n::std::result::Result::Ok(verdict) => verdict,\n\
             ::std::result::Result::Err(e) => {},\n}}\n",
            fail("function_panicked", "e", "::std::option::Option::None"),
        );
    }
    out.push_str("}\n");
    Ok(out)
}

/// Check that every contract can be translated before building anything.
pub(super) fn check(function: &Function) -> Result<&Plan, String> {
    let plan = function.plan.as_ref().map_err(String::clone)?;
    checker(0, &function.name, plan, false).map_err(|reason| {
        if plan.classes.contains(&Class::Async) {
            asynchronous::advise(reason)
        } else {
            reason
        }
    })?;
    Ok(plan)
}

pub(super) struct Program {
    pub(super) flavor: Flavor,
    /// For the user's file. The runtime around it has its own.
    pub(super) edition: Edition,
    /// Path below `src` and contents.
    pub files: Vec<(&'static str, String)>,
    /// Length of the user's file at the start of each module.
    pub lines: usize,
}

/// Functions by their position in the program.
pub(super) type Group<'a> = Vec<(usize, &'a Function, &'a Plan)>;

fn kept<'a>(plans: impl Iterator<Item = &'a Plan>) -> BTreeMap<usize, BTreeSet<usize>> {
    let mut kept = BTreeMap::<usize, BTreeSet<usize>>::new();
    for plan in plans {
        for (item, parts) in &plan.kept {
            kept.entry(*item).or_default().extend(parts);
        }
    }
    kept
}

/// The runtime shares these sorted, bounded hints across both modules.
/// Collect them before removing any functions satisfied by prior runs.
pub(super) struct Hints {
    pub numbers: Vec<u64>,
    pub texts: Vec<String>,
}

pub(super) fn hints<'a>(
    source: &str,
    file: &File,
    functions: impl Iterator<Item = &'a Function>,
    calls: Option<&calls::Plan>,
) -> Hints {
    let (mut numbers, mut texts) = (BTreeSet::new(), BTreeSet::new());
    for (i, wanted) in kept(functions.filter_map(|f| f.plan.as_ref().ok())) {
        // Read the original text, so literals in contracts count.
        let range = &file.items[i];
        if calls.is_some_and(|p| !p.keeps(range.start)) {
            continue;
        }
        let mut text =
            source.as_bytes()[range.start + file.offset..range.end + file.offset].to_vec();
        for (j, part) in file.parts[i].iter().enumerate() {
            if let Piece::Method(part) = part
                && !wanted.contains(&j)
            {
                analyze::blank(&mut text, part.start - range.start..part.end - range.start);
            }
        }
        let text = String::from_utf8(text).unwrap_or_default();
        literals(text.parse().unwrap_or_default(), &mut numbers, &mut texts);
    }
    Hints {
        numbers: numbers.into_iter().take(256).collect(),
        texts: texts
            .into_iter()
            .filter(|t| !t.is_empty())
            .take(256)
            .collect(),
    }
}

/// One module with the needed part of the user's file and the checkers.
pub(super) fn module(
    file: &File,
    group: &Group<'_>,
    calls: Option<&calls::Plan>,
    make_checker: impl Fn(usize, &str, &Plan) -> Result<String, String>,
) -> Result<String, Error> {
    let kept = kept(group.iter().map(|(_, _, plan)| *plan));
    let mut bytes = file.text.as_bytes().to_vec();
    let mut imports = String::new();
    for (i, range) in file.items.iter().enumerate() {
        let Some(wanted) = kept
            .get(&i)
            .filter(|_| calls.is_none_or(|p| p.keeps(range.start)))
        else {
            analyze::blank(&mut bytes, range.clone());
            continue;
        };
        for (j, part) in file.parts[i].iter().enumerate() {
            match part {
                Piece::Import(_) => analyze::blank(&mut bytes, range.clone()),
                Piece::Method(part) if !wanted.contains(&j) => {
                    analyze::blank(&mut bytes, part.clone());
                }
                Piece::Method(_) => {}
            }
            if let Piece::Import(text) = part
                && wanted.contains(&j)
            {
                let _ = writeln!(imports, "{text}");
            }
        }
    }
    let mut text =
        String::from_utf8(bytes).map_err(|_| Error::Input("invalid source range".into()))?;
    if let Some(calls) = calls {
        text = calls.instrument(&text)?;
    }
    let declared = kept.keys().filter_map(|&i| file.declares[i].clone());
    let mut checkers = file.types.implementations(&declared.collect());
    for (index, function, plan) in group {
        checkers.push_str(&make_checker(*index, &function.name, plan).map_err(Error::Input)?);
    }
    Ok(format!(
        "{text}\n\n{imports}\npub mod verificable_tests {{\nuse super::*;\n{checkers}}}\n"
    ))
}

pub(super) fn generation(plan: Option<&super::generation::Plan>) -> String {
    // The only data from the analysis are primitive widths, positions
    // and integer bounds. No part of a predicate is spliced in here.
    plan.map_or_else(|| "None".into(), |p| {
        format!(
            "Some(|| {{ use verificable_runtime::generation::{{Kind::*, Number, Op::*, Plan, Rule, Term::*}}; \
             Plan {{ kinds: vec!{:?}, rules: vec!{:?}, complete: {} }} }})",
            p.kinds, p.rules, p.complete
        )
    })
}

pub(super) fn generate(
    source: &str,
    file: &File,
    functions: &[&Function],
    flavor: Flavor,
    edition: Edition,
) -> Result<Program, Error> {
    generate_with_calls(source, file, functions, flavor, edition, None)
}

pub(super) fn generate_with_calls(
    source: &str,
    file: &File,
    functions: &[&Function],
    flavor: Flavor,
    edition: Edition,
    calls: Option<&calls::Plan>,
) -> Result<Program, Error> {
    let hints = hints(source, file, functions.iter().copied(), calls);
    generate_with_hints(file, functions, flavor, edition, &hints, calls)
}

pub(super) fn generate_with_hints(
    file: &File,
    functions: &[&Function],
    flavor: Flavor,
    edition: Edition,
    hints: &Hints,
    calls: Option<&calls::Plan>,
) -> Result<Program, Error> {
    generate_observed(file, functions, flavor, edition, hints, calls, None)
}

/// Only a single direct PBT target can install an input observer.
pub(super) fn generate_observed(
    file: &File,
    functions: &[&Function],
    flavor: Flavor,
    edition: Edition,
    hints: &Hints,
    calls: Option<&calls::Plan>,
    observer: Option<&str>,
) -> Result<Program, Error> {
    let all = functions
        .iter()
        .enumerate()
        .filter_map(|(i, f)| Some((i, *f, f.plan.as_ref().ok()?)));
    let (hazardous, safe): (Group<'_>, Group<'_>) =
        all.partition(|(_, _, plan)| plan.classes.contains(&Class::Unsafe));
    // The analysis decides from the text which functions need Miri. The
    // compiler sees more, for example the result of a macro, and stops if
    // one of the others has unsafe code.
    let mut modules = match flavor {
        Flavor::Direct => String::new(),
        Flavor::Tokio => "extern crate verificable_tokio as tokio;\n".into(),
        _ => "extern crate verificable_tokio as tokio;\nuse verificable_runtime::tasks;\n".into(),
    };
    let mut files = Vec::new();
    let mut targets = vec![String::new(); functions.len()];
    for (name, path, lint, group) in [
        ("subject", "subject.rs", "#[forbid(unsafe_code)]\n", &safe),
        ("unsafe_subject", "unsafe_subject.rs", "", &hazardous),
    ] {
        if group.is_empty() {
            continue;
        }
        let _ = writeln!(modules, "{lint}mod {name};");
        for (i, _, plan) in group {
            let generation = generation(plan.generation.as_ref());
            let shared: Vec<_> = plan
                .params
                .iter()
                .enumerate()
                .filter_map(|(i, param)| param.shared().then_some(i))
                .collect();
            targets[*i] = format!(
                "rt::Target {{ input: {name}::verificable_tests::input_{i}, run: {name}::verificable_tests::run_{i}, \
                 generation: {generation}, shared: &{shared:?} }}, "
            );
        }
        let text = module(file, group, calls, |index, name, plan| {
            let mut body = checker(index, name, plan, calls.is_some())?;
            if let Some(observer) = observer {
                body.push_str(observer);
            }
            Ok(body)
        })?;
        files.push((path, text));
    }
    let Hints { numbers, texts } = hints;
    let lines = file.text.lines().count();
    // Every path to std or tokio in the user's file now leads to the
    // replacements, also through aliases, macros and core.
    let start = calls.map_or_else(String::new, |p| {
        format!("rt::calls::start({});\n    ", p.len())
    });
    let measurement = if observer.is_some() {
        "Some(subject::verificable_tests::observations())"
    } else {
        "None"
    };
    let main = format!(
        "#![allow(warnings, clippy::all)]\nextern crate verificable_std as std;\n\
         extern crate verificable_std as core;\nuse verificable_runtime::{{choices, rt}};\n{modules}\n\
         fn main() {{\n    {start}rt::main(&[{}], choices::Hints {{ numbers: &{numbers:?}, texts: &{texts:?} }}, {lines}, {measurement});\n}}\n",
        targets.concat(),
    );
    files.push(("main.rs", main));
    Ok(Program {
        flavor,
        edition,
        files,
        lines,
    })
}

impl Program {
    pub fn overlapping(&self) -> bool {
        matches!(self.flavor, Flavor::Shuttle | Flavor::Plain)
    }

    pub fn dir(&self, runner: &Runner<'_>) -> PathBuf {
        runner.dir.join(self.flavor.directory())
    }

    /// Write it and confirm where every package comes from. An error text
    /// means that the pinned dependencies could not be downloaded.
    pub fn prepare(&self, runner: &Runner<'_>) -> Result<Result<(), String>, Error> {
        let dir = self.dir(runner);
        self.write(&dir)?;
        let lock = match self.flavor {
            Flavor::Tokio => Some(TOKIO),
            Flavor::Shuttle => Some(SHUTTLE),
            _ => None,
        };
        if let Some(lock) = lock {
            // A setting that stops proofs also ends this run.
            check_parents(&dir, cargo_home().as_deref())?;
            match dependencies::pin(runner, &dir, lock, cargo_home()) {
                Ok(()) => {}
                Err(Error::Tool { diagnostic, .. }) => {
                    let line = diagnostic.lines().find_map(|l| l.strip_prefix("error: "));
                    return Ok(Err(line.unwrap_or("cargo fetch failed").to_owned()));
                }
                Err(Error::Evidence(reason)) => return Ok(Err(reason)),
                Err(error) => return Err(error),
            }
        }
        // The same check as for proofs. A Cargo setting could add or replace
        // a package without changing Cargo.lock.
        let arguments = ["metadata", "--locked", "--offline", "--format-version", "1"];
        let metadata = runner.run(&dir, "dependencies", "cargo", &arguments)?;
        let local = match self.flavor {
            Flavor::Direct => &LOCAL[..3],
            _ => &LOCAL[..],
        };
        let pinned = lock.map(registry).unwrap_or_default();
        check_dependencies(&metadata, &dir, local, &pinned)?;
        Ok(Ok(()))
    }

    /// Compile it with the user's Cargo and return the executable.
    pub fn compile(&self, runner: &Runner<'_>) -> Result<PathBuf, Error> {
        self.build(runner, "test-build", &["build", "--locked", "--offline"])
    }

    /// Instrument only the binary crate, leaving its runtime and dependencies
    /// on the ordinary build path. The original result is already final.
    pub fn instrument(&self, runner: &Runner<'_>) -> Result<PathBuf, Error> {
        self.build(
            runner,
            "coverage-build",
            &[
                "rustc",
                "--locked",
                "--offline",
                "--",
                "-C",
                "instrument-coverage",
            ],
        )
    }

    fn build(
        &self,
        runner: &Runner<'_>,
        stage: &'static str,
        arguments: &[&str],
    ) -> Result<PathBuf, Error> {
        let dir = self.dir(runner);
        runner.run(&dir, stage, "cargo", arguments)?;
        let binary = format!("target/debug/{NAME}{}", std::env::consts::EXE_SUFFIX);
        let program = dir.join(binary);
        if !program.is_file() {
            let reason = "cargo built no test program at the expected path";
            return Err(Error::Evidence(reason.into()));
        }
        Ok(program)
    }

    fn write(&self, root: &Path) -> io::Result<()> {
        let tasks = self.flavor != Flavor::Direct;
        let own_edition = Edition::Rust2024;
        let (lock, flavor, dependency) = match self.flavor {
            Flavor::Direct => (DIRECT, "", ""),
            Flavor::Shuttle => (
                SHUTTLE,
                include_str!("harness/shuttle.rs"),
                "shuttle = \"=0.9.12\"",
            ),
            Flavor::Plain => (PLAIN, include_str!("harness/plain.rs"), ""),
            Flavor::Tokio => (
                TOKIO,
                include_str!("harness/tokio_pbt.rs"),
                r#"tokio = { version = "=1.55.1", default-features = false, features = ["rt", "sync", "time", "macros", "test-util"] }"#,
            ),
        };
        let runtime = ["verificable-runtime = { path = \"../verificable-runtime\" }"];
        let own: Vec<_> = LOCAL[1..if tasks { 4 } else { 3 }]
            .iter()
            .map(|name| format!("{name} = {{ path = \"{name}\" }}"))
            .collect();
        let own: Vec<_> = own.iter().map(String::as_str).collect();
        let mut library =
            "#![allow(warnings)]\npub mod choices;\nuse choices::MAX_LENGTH;\npub mod generation;\nmod guidance;\nmod score;\nmod memory;\n#[macro_use]\npub mod rt;\n"
                .to_owned();
        let mut files: Vec<(&str, String)> = vec![
            ("Cargo.lock", lock.into()),
            ("Cargo.toml", manifest(NAME, self.edition, &own) + PROFILE),
            (
                "verificable-runtime/src/choices.rs",
                include_str!("harness/choices.rs").into(),
            ),
            (
                "verificable-runtime/src/generation.rs",
                include_str!("generation/plan.rs").into(),
            ),
            (
                "verificable-runtime/src/guidance.rs",
                include_str!("harness/guidance.rs").into(),
            ),
            (
                "verificable-runtime/src/memory.rs",
                include_str!("harness/memory.rs").into(),
            ),
            (
                "verificable-runtime/src/rt.rs",
                include_str!("harness/rt.rs").into(),
            ),
            (
                "verificable-runtime/src/rt/calls.rs",
                include_str!("harness/rt/calls.rs").into(),
            ),
            (
                "verificable-runtime/src/rt/many.rs",
                include_str!("harness/rt/many.rs").into(),
            ),
            (
                "verificable-runtime/src/rt/many/feedback.rs",
                include_str!("harness/rt/many/feedback.rs").into(),
            ),
            (
                "verificable-runtime/src/score.rs",
                include_str!("search/guide.rs").into(),
            ),
            (
                "verificable-runtime/Cargo.toml",
                manifest(LOCAL[1], own_edition, &[dependency]),
            ),
            (
                "verificable-std/Cargo.toml",
                manifest(LOCAL[2], own_edition, if tasks { &runtime } else { &[] }),
            ),
            ("verificable-std/src/lib.rs", names::shim(tasks)),
        ];
        if self.overlapping() {
            library.push_str("pub mod tasks;\n");
            files.push((
                "verificable-runtime/src/tasks.rs",
                include_str!("harness/tasks.rs").into(),
            ));
        }
        if tasks {
            library.push_str("pub mod flavor;\n");
            let tokio = match self.flavor {
                Flavor::Tokio => "pub use verificable_runtime::flavor::subject::*;\n",
                _ => include_str!("harness/tokio.rs"),
            };
            files.extend([
                ("verificable-runtime/src/flavor.rs", flavor.into()),
                (
                    "verificable-tokio/Cargo.toml",
                    manifest(LOCAL[3], own_edition, &runtime),
                ),
                ("verificable-tokio/src/lib.rs", tokio.into()),
            ]);
        }
        files.push(("verificable-runtime/src/lib.rs", library));
        let own = self.files.iter();
        let own = own.map(|(path, contents)| (root.join("src").join(path), contents));
        let shared = files.iter();
        let shared = shared.map(|(path, contents)| (root.join(path), contents));
        for (path, contents) in own.chain(shared) {
            fs::create_dir_all(path.parent().expect("a file below the root"))?;
            fs::write(path, contents)?;
        }
        Ok(())
    }
}

/// The packages in a lock file that come from a registry.
fn registry(lock: &str) -> Vec<&str> {
    lock.split("[[package]]")
        .filter(|package| package.contains("\nsource = "))
        .filter_map(|package| package.split('"').nth(1))
        .collect()
}
