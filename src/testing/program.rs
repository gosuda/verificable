//! Write the test program: the needed part of the user's file, one checker
//! per function and the shared runtime.
use super::{
    analyze::{self, File, Function, Plan},
    contract,
    types::{Param, Pass},
};
use crate::{
    Error,
    process::Runner,
    project::check_dependencies,
};
use proc_macro2::{TokenStream, TokenTree};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

pub(super) const NAME: &str = "verificable-subject";

const MANIFEST: &str = r#"[package]
name = "verificable-subject"
version = "0.0.0"
edition = "2024"
publish = false

[workspace]

[profile.dev]
overflow-checks = true
debug-assertions = true
panic = "unwind"
debug = 0
"#;

const LOCK: &str = r#"version = 4

[[package]]
name = "verificable-subject"
version = "0.0.0"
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

/// How a call or a contract refers to argument `i` of the stored tuple.
fn place(param: &Param, tuple: &str, i: usize) -> String {
    let borrow = match param.pass {
        Pass::Value => "",
        Pass::Shared => "&",
        Pass::Mutable => "&mut ",
    };
    format!("{borrow}{tuple}.{i}{}", param.view)
}

fn local(param: &Param) -> String {
    match param.name.as_str() {
        "self" => "verificable_self".into(),
        name => name.into(),
    }
}

/// Bind the contract's names. Arguments passed by value or `&mut` refer to
/// the initial state, rebuilt from the same choices. A shared reference is
/// the object the function saw, which it may have changed through a cell.
fn bindings(params: &[Param], post: bool) -> String {
    let mut out = String::from("let verificable_old = verificable_again();\n");
    for (i, param) in params.iter().enumerate() {
        let name = local(param);
        let value = match param.pass {
            Pass::Value => format!("verificable_old.{i}"),
            Pass::Shared if post => format!("&verificable_live.{i}{}", param.view),
            _ => format!("&verificable_old.{i}{}", param.view),
        };
        let _ = writeln!(out, "let {name} = {value};");
        if post && param.mutable() {
            let _ = writeln!(
                out,
                "let verificable_final_{} = &verificable_live.{i}{};",
                param.name, param.view
            );
        }
    }
    out
}

fn checker(index: usize, name: &str, plan: &Plan) -> Result<String, String> {
    let owner = plan.owner.as_deref();
    let types: String = plan
        .params
        .iter()
        .map(|p| format!("{}, ", p.storage))
        .collect();
    let build = "crate::rt::Arb::arb(s), ".repeat(plan.params.len());
    let shown: String = plan
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            format!(
                "({:?}, crate::rt::Arb::show(&verificable_args.{i})), ",
                p.name
            )
        })
        .collect();
    let mut out = format!(
        "type Args{index} = ({types});\n\
         fn make_{index}(s: &mut crate::choices::Source) -> Args{index} {{ ({build}) }}\n\
         pub fn input_{index}(s: &mut crate::choices::Source) -> crate::rt::Input {{\n\
         let verificable_args = make_{index}(s);\n::std::vec![{shown}]\n}}\n"
    );
    let fail = |kind: &str, message: &str, result: &str| {
        format!(
            "return crate::rt::Verdict::Fail(crate::rt::Failure {{ kind: {kind:?}, message: {message}, \
             input: input_{index}(&mut crate::choices::Source::replay(verificable_choices.clone())), \
             result: {result} }})"
        )
    };
    let _ = write!(
        out,
        "pub fn run_{index}(s: &mut crate::choices::Source) -> crate::rt::Verdict {{\n\
         use crate::rt::NoDebug as _;\n\
         let mut verificable_live = make_{index}(s);\n\
         let verificable_choices = s.choices();\n\
         let verificable_again = || make_{index}(&mut crate::choices::Source::replay(verificable_choices.clone()));\n"
    );
    if let Some(requires) = &plan.contracts.requires {
        let condition = contract::rewrite(requires.clone(), &plan.params, owner, false)?;
        let _ = write!(
            out,
            "match crate::rt::guard(|| -> bool {{\n{}{condition}\n}}) {{\n\
             ::std::result::Result::Ok(true) => {{}}\n\
             ::std::result::Result::Ok(false) => return crate::rt::Verdict::Filtered,\n\
             ::std::result::Result::Err(e) => {},\n}}\n",
            bindings(&plan.params, false),
            fail("requires_panicked", "e", "::std::option::Option::None"),
        );
    }
    let arguments: Vec<_> = plan
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| place(p, "verificable_live", i))
        .collect();
    let mut call = format!("super::{name}({})", arguments.join(", "));
    if plan.unsafe_call {
        call = format!("unsafe {{ {call} }}");
    }
    let _ = write!(
        out,
        "let verificable_result = match crate::rt::guard(|| {call}) {{\n\
         ::std::result::Result::Ok(value) => value,\n\
         ::std::result::Result::Err(e) => {},\n}};\n",
        fail("function_panicked", "e", "::std::option::Option::None"),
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
            bindings(&plan.params, true),
            fail(
                "ensures_violated",
                "::std::string::String::new()",
                "verificable_shown"
            ),
            fail("ensures_panicked", "e", "verificable_shown"),
        );
    }
    out.push_str("crate::rt::Verdict::Pass(crate::rt::Observed::default())\n}\n");
    Ok(out)
}

/// Check that every contract can be translated before building anything.
pub(super) fn check(function: &Function) -> Result<&Plan, String> {
    let plan = function.plan.as_ref().map_err(String::clone)?;
    checker(0, &function.name, plan)?;
    Ok(plan)
}

pub(super) struct Program {
    subject: String,
    main: String,
    /// Length of the user's file at the start of `subject`.
    pub lines: usize,
}

pub(super) fn generate(
    source: &str,
    file: &File,
    functions: &[&Function],
) -> Result<Program, Error> {
    let plans: Vec<_> = functions
        .iter()
        .filter_map(|f| Some((f, f.plan.as_ref().ok()?)))
        .collect();
    let kept: BTreeSet<usize> = plans
        .iter()
        .flat_map(|(_, plan)| plan.items.clone())
        .collect();
    let mut bytes = file.text.as_bytes().to_vec();
    let (mut numbers, mut texts) = (BTreeSet::new(), BTreeSet::new());
    for (i, range) in file.items.iter().enumerate() {
        if kept.contains(&i) {
            // Read the original text, so literals in contracts count.
            let text = &source[range.start + file.offset..range.end + file.offset];
            literals(text.parse().unwrap_or_default(), &mut numbers, &mut texts);
        } else {
            analyze::blank(&mut bytes, range.clone());
        }
    }
    let declared = kept.iter().flat_map(|&i| file.names[i].clone()).collect();
    let text = String::from_utf8(bytes).map_err(|_| Error::Input("invalid source range".into()))?;
    let mut checkers = String::new();
    let mut targets = String::new();
    for (i, (function, plan)) in plans.iter().enumerate() {
        checkers.push_str(&checker(i, &function.name, plan).map_err(Error::Input)?);
        let _ = write!(
            targets,
            "rt::Target {{ input: subject::verificable_tests::input_{i}, run: subject::verificable_tests::run_{i} }}, "
        );
    }
    let subject = format!(
        "{text}\n\n#[allow(warnings, clippy::all)]\npub mod verificable_tests {{\nuse super::*;\n{}{checkers}}}\n",
        file.types.implementations(&declared),
    );
    let numbers: Vec<_> = numbers.into_iter().take(256).collect();
    let texts: Vec<_> = texts
        .into_iter()
        .filter(|t| !t.is_empty())
        .take(256)
        .collect();
    let lines = text.lines().count();
    let main = format!(
        "#![allow(warnings)]\nmod choices;\nmod rt;\nmod subject;\n\nfn main() {{\n    \
         rt::main(&[{targets}], choices::Hints {{ numbers: &{numbers:?}, texts: &{texts:?} }}, {lines});\n}}\n",
    );
    Ok(Program {
        subject,
        main,
        lines,
    })
}

impl Program {
    /// Compile it with the user's Cargo and return the executable.
    pub fn build(&self, runner: &Runner<'_>) -> Result<PathBuf, Error> {
        self.write(runner.dir)?;
        fs::create_dir(runner.dir.join("run"))?;
        // The same check as for proofs. A Cargo setting could add or replace
        // a package without changing Cargo.lock.
        let arguments = ["metadata", "--locked", "--offline", "--format-version", "1"];
        let metadata = runner.run(runner.dir, "dependencies", "cargo", &arguments)?;
        check_dependencies(&metadata, runner.dir, &[NAME], &[])?;
        let arguments = ["build", "--locked", "--offline"];
        runner.run(runner.dir, "test-build", "cargo", &arguments)?;
        let binary = format!("target/debug/{NAME}{}", std::env::consts::EXE_SUFFIX);
        let program = runner.dir.join(binary);
        if !program.is_file() {
            let reason = "cargo built no test program at the expected path";
            return Err(Error::Evidence(reason.into()));
        }
        Ok(program)
    }

    fn write(&self, root: &Path) -> io::Result<()> {
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("Cargo.toml"), MANIFEST)?;
        fs::write(root.join("Cargo.lock"), LOCK)?;
        fs::write(
            root.join("src/choices.rs"),
            include_str!("harness/choices.rs"),
        )?;
        fs::write(root.join("src/rt.rs"), include_str!("harness/rt.rs"))?;
        fs::write(root.join("src/subject.rs"), &self.subject)?;
        fs::write(root.join("src/main.rs"), &self.main)
    }
}
