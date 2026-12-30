//! Reproduce the Rust side of the proof obligation before looking up an
//! earlier kernel replay. No generated Lean code is read from the cache.
use super::{Entry, Key, Method};
use crate::{
    CallGraph, Report, Theorem, Verifier, correspondence, input::Input, proof::NATIVE_TACTICS,
    testing::Edition,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

fn identity(
    original: &str,
    input: &Input<'_>,
    scope: Option<&CallGraph>,
    edition: Edition,
) -> Option<Key> {
    let selected = scope.map_or(&[][..], |g| g.targets.as_slice());
    let mut key = Key::new();
    key.add(edition.as_str())
        .add(input.mode.to_string())
        .add(input.source.as_bytes())
        .add([u8::from(input.normalized_postcondition)]);
    if let Some(graph) = scope {
        key.add(graph.scope.to_string())
            .add(graph.root.as_deref().unwrap_or(""))
            .add([u8::from(graph.excludes_debug)]);
        if selected
            .iter()
            .any(|t| t.method.is_some() || !t.types.is_empty())
        {
            key.add(original);
        }
        for t in selected {
            key.add(&t.name)
                .add(&t.extracted)
                .add(original.get(t.start..t.end)?);
        }
    } else {
        key.add("strict").add(original);
    }
    key.add(correspondence::script(original, input, selected).ok()?);
    Some(key)
}

pub(crate) fn entry(
    verifier: &Verifier,
    original: &str,
    input: &Input<'_>,
    scope: Option<&CallGraph>,
    edition: Edition,
) -> Entry {
    if !super::active() {
        return Entry::new(Method::Lean, "", None);
    }
    let names = input
        .targets
        .iter()
        .map(|t| t.name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let key = if verifier.keep.is_some() || !verifier.reuse_dependencies {
        None
    } else {
        identity(original, input, scope, edition)
    };
    Entry::new(Method::Lean, &names, key)
}

pub(crate) fn encode(report: &Report) -> Value {
    let theorems: Vec<_> = report
        .theorems
        .iter()
        .map(|t| {
            json!({
                "name":t.name,"conditions":t.conditions,"axioms":t.axioms
            })
        })
        .collect();
    json!({"status":"replayed","mode":report.mode.to_string(),"theorems":theorems,"rungs":report.rungs})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    name: String,
    conditions: usize,
    axioms: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    status: String,
    mode: String,
    theorems: Vec<Proof>,
    rungs: Vec<String>,
}

pub(crate) fn decode(value: &Value, input: &Input<'_>) -> Option<Report> {
    let data: Evidence = serde_json::from_value(value.clone()).ok()?;
    if data.status != "replayed"
        || data.mode != input.mode.to_string()
        || data.theorems.is_empty()
        || data.theorems.len() != input.targets.len()
        || data
            .rungs
            .iter()
            .any(|t| !NATIVE_TACTICS.contains(&t.as_str()))
    {
        return None;
    }
    let mut remaining = data.rungs.len();
    let mut theorems = Vec::new();
    for (t, expected) in data.theorems.into_iter().zip(&input.targets) {
        let mut seen = HashSet::new();
        if t.name != format!("subject.{}.spec.proof", expected.name)
            || t.axioms.iter().any(|a| {
                !matches!(a.as_str(), "propext" | "Classical.choice" | "Quot.sound")
                    || !seen.insert(a)
            })
        {
            return None;
        }
        remaining = remaining.checked_sub(t.conditions)?;
        theorems.push(Theorem {
            name: t.name,
            conditions: t.conditions,
            axioms: t.axioms,
        });
    }
    (remaining == 0).then_some(Report {
        mode: input.mode,
        theorems,
        rungs: data.rungs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input;

    #[test]
    fn recheck_target_order_axioms_and_complete_trace() {
        let input = input::parse("pub fn pass(x:u8)->u8{x}").unwrap();
        let proof = Report {
            mode: input.mode,
            theorems: vec![Theorem {
                name: "subject.pass.spec.proof".into(),
                conditions: 1,
                axioms: vec!["propext".into()],
            }],
            rungs: vec!["omega".into()],
        };
        let value = encode(&proof);
        assert_eq!(decode(&value, &input).unwrap().theorems, proof.theorems);
        for (path, bad) in [
            ("/status", json!("open_goals")),
            ("/mode", json!("contracts")),
            ("/theorems/0/name", json!("subject.other.spec.proof")),
            ("/theorems/0/conditions", json!(2)),
            ("/theorems/0/axioms", json!(["sorryAx"])),
            ("/theorems/0/axioms", json!(["propext", "propext"])),
            ("/theorems", json!([])),
            ("/rungs", json!([])),
            ("/rungs", json!(["unknown"])),
        ] {
            let mut altered = value.clone();
            *altered.pointer_mut(path).unwrap() = bad;
            assert!(decode(&altered, &input).is_none(), "{path}");
        }
    }
}
