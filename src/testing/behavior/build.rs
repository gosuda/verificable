//! Emit two private modules and paired PBT checks per matched declaration.
//! Only the comparison harness can see both versions. The user's names,
//! helper calls, imports and local statics resolve in their original module.
use super::super::{
    Edition,
    analyze::{File, Plan},
    calls, contract, generation,
    objects::Objects,
    program::{self, Flavor, Group, Hints, Program},
};
use super::select::Row;
use crate::Error;
use std::{collections::BTreeSet, fmt::Write};

fn checker(
    file: &File,
    index: usize,
    name: &str,
    plan: &Plan,
    globals: Option<&[String]>,
) -> Result<String, String> {
    let objects = Objects::new(&plan.params, true);
    let mut out = program::inputs(index, name, plan, &objects);
    let state = globals.map_or_else(
        || "::std::option::Option::None".to_owned(),
        |names| {
            let mut reads = String::new();
            for name in names {
                let _ = write!(
                    reads,
                    "crate::behavior::State(&super::{name}).read(&mut crate::behavior::Aliases::new())?, "
                );
            }
            format!("::std::option::Option::Some(::std::vec![{reads}])")
        },
    );
    let _ = writeln!(
        out,
        "pub fn globals_{index}() -> ::std::option::Option<::std::vec::Vec<::std::string::String>> {{\n\
         use crate::behavior::UnsupportedState as _;\n{state}\n}}"
    );
    if let Some(requires) = &plan.contracts.requires {
        let _ = writeln!(
            out,
            "pub fn accepts_{index}(tape: &[u64]) -> ::std::result::Result<bool, ::std::string::String> {{"
        );
        let guard =
            contract::rewrite(requires.clone(), &plan.params, plan.owner.as_deref(), false)?;
        let _ = write!(
            out,
            "{}let verificable_again = || make_{index}(&mut crate::choices::Source::replay(tape.to_vec()));\n\
             {}crate::rt::guard(|| -> bool {{\n{}{guard}\n}})\n",
            plan.bindings,
            calls::GUARD_LINTS,
            program::bindings(&plan.params, &objects, false),
        );
        out.push_str("}\n");
    }
    let (clones, call) = program::invocation(name, plan, &objects);
    let mut owners = String::new();
    for (i, param) in plan.params.iter().enumerate() {
        if param.shared() {
            // Immutable plain values such as slices of bytes have no shared
            // allocation to register. Avoid formatting them on every call.
            if syn::parse_str(&param.storage).is_ok_and(|ty| file.types.constant(&ty)) {
                continue;
            }
            let _ = writeln!(
                owners,
                "crate::behavior::State(&verificable_live.{i}).remember(&mut verificable_aliases);"
            );
        } else if param.counted {
            let _ = writeln!(
                owners,
                "if let ::std::option::Option::Some(verificable_owner) = &verificable_kept_{i} {{ crate::behavior::State(verificable_owner).remember(&mut verificable_aliases); }}"
            );
        }
    }
    let _ = write!(
        out,
        "pub fn observe_{index}(tape: &[u64]) -> ::std::option::Option<crate::behavior::Observation> {{\n\
         use crate::behavior::{{Unsupported as _, UnsupportedState as _}};\n\
         let mut verificable_live = make_{index}(&mut crate::choices::Source::replay(tape.to_vec()));\n\
         {clones}let mut verificable_aliases = crate::behavior::Aliases::new();\n\
         {owners}let (result_type, result) = crate::behavior::Call(|| {call}).observe(&mut verificable_aliases)?;\n\
         let after = ::std::vec!["
    );
    for (i, param) in plan.params.iter().enumerate().filter(|(_, p)| p.mutable()) {
        let _ = write!(
            out,
            "({:?}.into(), crate::behavior::State(&verificable_live.{i}).read(&mut verificable_aliases)?), ",
            param.name
        );
    }
    out.push_str(
        "];\n::std::option::Option::Some(crate::behavior::Observation { result_type, result, after })\n}\n",
    );
    Ok(out)
}

// These are bounded proposals, never substitutions for a predicate.
// Keep the same plan when both sides have identical requirements.
fn combined(a: &Plan, b: &Plan) -> Option<generation::Plan> {
    match (&a.generation, &b.generation) {
        (Some(a), Some(b)) if a.kinds == b.kinds => {
            let mut plan = a.clone();
            for rule in &b.rules {
                if !plan.rules.contains(rule) {
                    plan.rules.push(*rule);
                }
            }
            plan.complete &= b.complete;
            Some(plan)
        }
        (a, b) => a.as_ref().or(b.as_ref()).cloned(),
    }
}

fn merge<T: Ord>(a: Vec<T>, b: Vec<T>) -> Vec<T> {
    let hints = a.into_iter().chain(b).collect::<BTreeSet<_>>();
    hints.into_iter().take(256).collect()
}

fn module(file: &File, group: &Group<'_>, rows: &[Row], side: usize) -> Result<String, Error> {
    let mut module = program::module(file, group, None, |i, name, plan| {
        checker(file, i, name, plan, rows[i].globals[side].as_deref())
    })?;
    let declared: BTreeSet<_> = group
        .iter()
        .flat_map(|(_, _, plan)| plan.kept.keys())
        .filter_map(|&index| file.declares[index].as_deref())
        .collect();
    for name in declared {
        let show =
            |field: &str| format!("crate::behavior::State({field}).read(verificable_aliases)?");
        if let Some(arms) = file.types.field_arms(name, show) {
            let _ = writeln!(
                module,
                "impl crate::behavior::Snapshot for {name} {{\n\
                 fn snapshot(&self, verificable_aliases: &mut crate::behavior::Aliases) -> ::std::option::Option<::std::string::String> {{\n\
                 use crate::behavior::UnsupportedState as _;\n\
                 ::std::option::Option::Some(match self {{ {arms} }}) }}\n}}"
            );
        }
    }
    Ok(module)
}

pub(super) fn generate(
    old: (&str, &File, &Group<'_>),
    new: (&str, &File, &Group<'_>),
    rows: &[Row],
    edition: Edition,
) -> Result<Program, Error> {
    let hints = |(source, file, group): (&str, &File, &Group<'_>)| {
        program::hints(source, file, group.iter().map(|(_, f, _)| *f), None)
    };
    let (a, b) = (hints(old), hints(new));
    let Hints { numbers, texts } = Hints {
        numbers: merge(a.numbers, b.numbers),
        texts: merge(a.texts, b.texts),
    };
    let lines = old.1.text.lines().count().max(new.1.text.lines().count());
    let mut main = String::from(
        "#![allow(warnings, clippy::all)]\n#![forbid(unsafe_code)]\n\
         extern crate verificable_std as std;\nextern crate verificable_std as core;\n\
         use verificable_runtime::{choices, rt};\nmod behavior;\nmod old;\nmod new;\n",
    );
    let mut targets = String::new();
    for ((i, _, a), (_, _, b)) in old.2.iter().zip(new.2) {
        let side = |name, p: &Plan| {
            let guard = if p.contracts.requires.is_some() {
                format!("Some({name}::verificable_tests::accepts_{i})")
            } else {
                "None".to_owned()
            };
            format!(
                "behavior::Side {{ input: {name}::verificable_tests::input_{i}, \
                 accepts: {guard}, globals: {name}::verificable_tests::globals_{i}, \
                 observe: {name}::verificable_tests::observe_{i} }}"
            )
        };
        let _ = writeln!(
            main,
            "fn compare_{i}(s: &mut choices::Source, mode: behavior::Mode) -> rt::Verdict {{ behavior::compare(s, {}, {}, mode) }}",
            side("old", a),
            side("new", b)
        );
        let generation = program::generation(combined(a, b).as_ref());
        // Slot 2*i runs the two versions. The other slot either checks the
        // predicates alone or generates tapes for process-isolated calls.
        let modes = if rows[*i].isolated() {
            ["Isolated", "Inputs"]
        } else {
            ["Common", "Guards"]
        };
        for mode in modes {
            let _ = writeln!(
                targets,
                "rt::Target {{ input: old::verificable_tests::input_{i}, run: |s| compare_{i}(s, behavior::Mode::{mode}), generation: {generation}, shared: &[] }},"
            );
        }
    }
    let _ = writeln!(
        main,
        "fn main() {{ rt::main(&[{targets}], choices::Hints {{ numbers: &{numbers:?}, texts: &{texts:?} }}, {lines}, None); }}"
    );
    Ok(Program {
        flavor: Flavor::Direct,
        edition,
        files: vec![
            ("main.rs", main),
            ("behavior.rs", include_str!("harness.rs").into()),
            ("old.rs", module(old.1, old.2, rows, 0)?),
            ("new.rs", module(new.1, new.2, rows, 1)?),
        ],
        lines,
    })
}
