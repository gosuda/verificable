//! Emit two private modules and one PBT target per matched declaration.
//! Only the comparison harness can see both versions. The user's names,
//! helper calls, imports and local statics resolve in their original module.
use super::super::{
    Edition,
    analyze::{File, Plan},
    calls, contract, generation,
    objects::Objects,
    program::{self, Flavor, Group, Hints, Program},
};
use crate::Error;
use std::{collections::BTreeSet, fmt::Write};

fn checker(index: usize, name: &str, plan: &Plan) -> Result<String, String> {
    let objects = Objects::new(&plan.params, true);
    let mut out = program::inputs(index, name, plan, &objects);
    let _ = writeln!(
        out,
        "pub fn accepts_{index}(tape: &[u64]) -> ::std::result::Result<bool, ::std::string::String> {{"
    );
    if let Some(requires) = &plan.contracts.requires {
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
    } else {
        out.push_str("::std::result::Result::Ok(true)\n");
    }
    let (clones, call) = program::invocation(name, plan, &objects);
    let _ = write!(
        out,
        "}}\npub fn observe_{index}(tape: &[u64]) -> ::std::option::Option<crate::behavior::Observation> {{\n\
         use crate::behavior::{{Unsupported as _, UnsupportedState as _}};\n\
         let mut verificable_live = make_{index}(&mut crate::choices::Source::replay(tape.to_vec()));\n\
         {clones}let result = crate::behavior::Call(|| {call}).observe()?;\n\
         let after = ::std::vec!["
    );
    for (i, param) in plan.params.iter().enumerate().filter(|(_, p)| p.mutable()) {
        let _ = write!(
            out,
            "({:?}.into(), crate::behavior::State(&verificable_live.{i}).read()?), ",
            param.name
        );
    }
    out.push_str(
        "];\n::std::option::Option::Some(crate::behavior::Observation { result, after })\n}\n",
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

fn module(file: &File, group: &Group<'_>) -> Result<String, Error> {
    let mut module = program::module(file, group, None, checker)?;
    let declared: BTreeSet<_> = group
        .iter()
        .flat_map(|(_, _, plan)| plan.kept.keys())
        .filter_map(|&index| file.declares[index].as_deref())
        .collect();
    for name in declared {
        let show = |field: &str| format!("crate::behavior::State({field}).read()?");
        if let Some(arms) = file.types.field_arms(name, show) {
            let _ = writeln!(
                module,
                "impl crate::behavior::Snapshot for {name} {{\n\
                 fn snapshot(&self) -> ::std::option::Option<::std::string::String> {{\n\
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
        let side = |name| {
            format!(
                "behavior::Side {{ input: {name}::verificable_tests::input_{i}, \
             accepts: {name}::verificable_tests::accepts_{i}, observe: {name}::verificable_tests::observe_{i} }}"
            )
        };
        let _ = writeln!(
            main,
            "fn compare_{i}(s: &mut choices::Source) -> rt::Verdict {{ behavior::compare(s, {}, {}) }}",
            side("old"),
            side("new")
        );
        let generation = program::generation(combined(a, b).as_ref());
        let _ = writeln!(
            targets,
            "rt::Target {{ input: old::verificable_tests::input_{i}, run: compare_{i}, generation: {generation}, shared: &[] }},"
        );
    }
    let _ = writeln!(
        main,
        "fn main() {{ rt::main(&[{targets}], choices::Hints {{ numbers: &{numbers:?}, texts: &{texts:?} }}, {lines}); }}"
    );
    Ok(Program {
        flavor: Flavor::Direct,
        edition,
        files: vec![
            ("main.rs", main),
            ("behavior.rs", include_str!("harness.rs").into()),
            ("old.rs", module(old.1, old.2)?),
            ("new.rs", module(new.1, new.2)?),
        ],
        lines,
    })
}
