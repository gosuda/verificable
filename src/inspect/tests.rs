use super::*;
use crate::{Report, Theorem, input};
use serde_json::json;

#[test]
fn scopes_are_local_and_restored_even_on_unwind() {
    assert!(!requested());
    let (result, listing) = collect(|| {
        assert!(requested());
        assert!(!std::thread::spawn(requested).join().unwrap());
        let nested = std::panic::catch_unwind(|| collect::<()>(|| panic!("aborted")));
        assert!(nested.is_err());
        assert!(requested());
        Err::<(), _>(Error::Timeout("replay"))
    });
    assert!(matches!(result, Err(Error::Timeout("replay"))));
    assert!(listing.is_none());
    assert!(!requested());
}

const GOALS: &str = "VERIFICABLE GOALS same 0\n";
const AUDIT: &str = "VERIFICABLE CHECKED subject.same.spec.proof propext\n";

fn report() -> Report {
    Report {
        mode: crate::Mode::PanicFreedom,
        theorems: vec![Theorem {
            name: "subject.same.spec.proof".to_owned(),
            conditions: 0,
            axioms: vec!["propext".to_owned()],
        }],
        rungs: vec![],
    }
}

// A synthetic protocol fixture, independent of the Lean rendering.
fn transcript() -> String {
    let mut text = String::new();
    let mut add = |name: &str, value: &str, dependencies: &[&str]| {
        let row = json!({
            "name": name,
            "kind": if value.is_empty() { "theorem" } else { "definition" },
            "type": "statement",
            "value": value,
            "dependencies": dependencies,
            "axioms": if name.ends_with(".proof") { vec!["propext"] } else { vec![] },
        });
        text.push_str(&row.to_string());
        text.push('\n');
    };
    add("subject.same.spec.proof", "", &["subject.same.spec"]);
    add(
        "Verificable.Source.same.correct",
        "",
        &[
            "Verificable.Source.same.body",
            "Verificable.Source.same.post",
        ],
    );
    add(
        "subject.same.spec",
        "specification",
        &["subject.same", "subject.same.post"],
    );
    add(
        "subject.same.spec.correspondence",
        "",
        &["subject.same", "subject.same.post", "subject.same.spec"],
    );
    for (part, actual) in [("body", "subject.same"), ("post", "subject.same.post")] {
        let model = format!("Verificable.Source.same.{part}");
        add(&format!("{model}_eq"), "", &[&model, actual]);
        add(actual, "extracted body", &["Aeneas.Std.RustM"]);
        add(&model, "source body", &["Aeneas.Std.RustM"]);
    }
    text
}

#[test]
fn require_exact_names_roles_complete_lookups_and_bounded_output() {
    let input = input::parse("fn same(n: u8) -> u8 { n }").unwrap();
    let plan = || Plan::new(&input, &[], &report(), GOALS, AUDIT).unwrap();
    let valid = transcript();
    let listing = plan().decode(&valid, valid.len()).unwrap();
    assert_eq!(listing[0].goals, Some(0));
    assert_eq!(listing[0].value, None);
    assert_eq!(listing[1].goals, None);
    assert_eq!(listing[1].role, "source_correct");
    assert_eq!(listing.len(), 10);
    assert!(plan().names(1).is_err());
    assert!(plan().decode(&valid, valid.len() - 1).is_err());
    let omitted = valid.split_once('\n').unwrap().1;
    for bad in [
        omitted.to_owned(),
        valid.trim_end().to_owned(),
        valid.clone() + &valid,
        valid.clone() + "\n",
        valid.replacen("same.spec.proof", "other.spec.proof", 1),
        valid.replacen("same.body", "different.body", 1),
        valid.replacen("theorem", "definition", 1),
        valid.replacen("propext", "sorryAx", 1),
        valid.replacen("propext", "Quot.sound", 1),
        valid.replacen("statement", "", 1),
        valid.replacen("statement", "omitted ⋯", 1),
        valid.replacen("extracted body", "", 1),
        valid.replacen(r#""value":"""#, r#""value":"proof term""#, 1),
        valid.replacen(r#""axioms":[]"#, r#""axioms":["sorryAx"]"#, 1),
        valid.replacen(r#""axioms":[]"#, r#""axioms":["propext","propext"]"#, 1),
        valid.replacen(r#""type":"statement""#, r#""type":"ok","type":"extra""#, 1),
        valid.replacen(
            r#""type":"statement""#,
            r#""type":"ok","extra":"unexpected""#,
            1,
        ),
    ] {
        assert_ne!(bad, valid);
        assert!(matches!(
            plan().decode(&bad, MAX_BYTES),
            Err(Error::Evidence(_))
        ));
    }
}

#[test]
fn individual_proof_records_must_match_the_report() {
    let input = input::parse("fn same(n: u8) -> u8 { n }").unwrap();
    let check = |log: &str, audit: &str| Plan::new(&input, &[], &report(), log, audit).is_ok();
    assert!(check(GOALS, AUDIT));
    assert!(!check(&GOALS.replace("same 0", "same 1"), AUDIT));
    assert!(!check(&GOALS.repeat(2), AUDIT));
    assert!(!check(GOALS, &AUDIT.replace("propext", "Quot.sound")));
    assert!(!check(GOALS, &AUDIT.replace("CHECKED", "DOMAIN")));
    assert!(!check(GOALS, &AUDIT.repeat(2)));
    assert!(!check(GOALS, ""));
}

#[test]
fn a_later_error_discards_every_earlier_component() {
    let (result, listing) = collect(|| {
        let input = input::parse("fn same(n: u8) -> u8 { n }")?;
        let declarations =
            Plan::new(&input, &[], &report(), GOALS, AUDIT)?.decode(&transcript(), MAX_BYTES)?;
        CURRENT.with_borrow_mut(|current| current.as_mut().unwrap().declarations = declarations);
        Err::<(), _>(Error::OpenGoals {
            diagnostic: "unresolved".into(),
        })
    });
    assert!(matches!(result, Err(Error::OpenGoals { .. })));
    assert!(listing.is_none());
    assert!(!requested());
}

// A higher-level report may carry a proof failure inside Ok. Simulate an
// inspected component followed by a failure before the report is returned.
#[test]
fn an_embedded_error_never_publishes_an_earlier_listing() {
    let (result, listing) = collect(|| {
        let failed = verification(|| {
            let input = input::parse("fn same(n: u8) -> u8 { n }")?;
            let rows = Plan::new(&input, &[], &report(), GOALS, AUDIT)?
                .decode(&transcript(), MAX_BYTES)?;
            CURRENT.with_borrow_mut(|s| s.as_mut().unwrap().declarations = rows);
            Err::<(), _>(Error::OpenGoals {
                diagnostic: "open".into(),
            })
        });
        Ok(failed)
    });
    assert!(matches!(result, Ok(Err(Error::OpenGoals { .. }))));
    assert!(listing.is_none());
}

#[test]
fn names_must_resolve_once_across_components() {
    let (result, listing) = collect(|| {
        verification(|| {
            let input = input::parse("fn same(n: u8) -> u8 { n }")?;
            let mut rows = Plan::new(&input, &[], &report(), GOALS, AUDIT)?
                .decode(&transcript(), MAX_BYTES)?;
            let mut conflict = rows[0].clone();
            conflict.target = "other".into();
            rows.push(conflict);
            CURRENT.with_borrow_mut(|s| s.as_mut().unwrap().declarations = rows);
            Ok(())
        })
    });
    assert!(matches!(result, Err(Error::Evidence(_))));
    assert!(listing.is_none());
}

#[test]
fn a_second_call_cannot_replace_or_extend_the_first() {
    let (result, listing) = collect(|| {
        verification(|| Ok(()))?;
        let _ = verification(|| Ok(()));
        Ok(())
    });
    assert!(matches!(result, Err(Error::Evidence(_))));
    assert!(listing.is_none());
}
