use super::*;
use verificable::scan_with_calls;

const CHAIN: &str = include_str!("../../../../cases/chain.rs");
const CALLS: &str = include_str!("../../../../cases/call_expressions.rs");

fn diagnose(graph: &CallGraph, records: &[(&str, &str)], shift: usize) -> Option<OpenGoals> {
    let records = records
        .iter()
        .map(|(n, k)| (n.to_string(), k.to_string()))
        .collect();
    identify(graph, Some(records), shift, |t| {
        Some(format!("pricing::{}", t.name))
    })
}

#[test]
fn a_checked_helper_explains_the_caller_without_becoming_a_new_failure() {
    let graph = scan_with_calls(CHAIN, Some("quote")).unwrap();
    let result = diagnose(&graph, &[("cap", "spec")], 17).unwrap();
    assert_eq!(result.origin, "dependency");
    let g = &result.obligations[0];
    assert_eq!(g.path, ["pricing::quote", "pricing::price", "pricing::cap"]);
    assert_eq!(g.via.len(), 2);
    for (site, expected) in g.via.iter().zip(["price(n)", "cap(n)"]) {
        assert_eq!(&CHAIN[site.range.start - 17..site.range.end - 17], expected);
    }
    assert!(g.precondition_sites.is_empty());
    assert_eq!(g.declaration, "subject.cap.spec.proof");
    let range = g.range.clone();
    assert!(CHAIN[range.start - 17..range.end - 17].contains("fn cap"));
    let result = diagnose(&graph, &[("cap", "spec"), ("quote", "spec")], 0).unwrap();
    assert_eq!(result.origin, "local");
    assert_eq!(result.obligations.len(), 2);
    assert_eq!(result.obligations[1].path, ["pricing::quote"]);
}

#[test]
fn graph_membership_and_duplicate_or_disconnected_records_are_insufficient() {
    let mut graph = scan_with_calls(CHAIN, Some("quote")).unwrap();
    assert!(identify(&graph, None, 0, |_| unreachable!()).is_none());
    for invalid in [
        &[][..],
        &[("cap", "spec"), ("cap", "spec")],
        &[("unknown", "spec")],
        &[("price", "calls")],
        &[("quote", "other")],
    ] {
        assert!(diagnose(&graph, invalid, 0).is_none());
    }
    assert!(diagnose(&graph, &[("cap", "spec")], usize::MAX).is_none());
    graph.calls.remove("price");
    assert!(diagnose(&graph, &[("cap", "spec")], 0).is_none());
    assert_eq!(OpenGoals::unknown().to_string(), "origin=unknown");
}

#[test]
fn a_calls_theorem_identifies_its_caller_and_retains_both_possible_sites() {
    let graph = scan_with_calls(CALLS, Some("twice")).unwrap();
    let result = diagnose(&graph, &[("twice", "calls"), ("twice", "spec")], 0).unwrap();
    let goal = &result.obligations[0];
    assert_eq!(goal.declaration, "subject.twice.calls.proof");
    let sites = &goal.precondition_sites;
    assert_eq!(sites.len(), 2);
    assert_ne!(sites[0].range, sites[1].range);
    for s in sites {
        assert_eq!(&CALLS[s.range.clone()], "small(cap(n))");
        assert_eq!(
            &CALLS[s.requires.clone().unwrap()],
            "#[hax_lib::requires(n < 11)]"
        );
    }
    assert!(result.obligations[1].precondition_sites.is_empty());
    let dependent = diagnose(&graph, &[("small", "spec")], 0).unwrap();
    assert_eq!(dependent.obligations[0].via.len(), 2);
    assert_eq!(dependent.origin, "dependency");
}
