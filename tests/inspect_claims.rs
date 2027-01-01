//! Opt-in inspection of the actual declarations, independent of the CLI.
use verificable::{Error, inspect, verify};

#[test]
fn input_errors_and_checks_without_replays_never_have_a_listing() {
    let (result, listing) = inspect::collect(|| verify("pub fn invalid("));
    assert!(matches!(result, Err(Error::Syntax(_))));
    assert!(listing.is_none());
    let (result, listing) = inspect::collect(|| Ok(()));
    assert!(matches!(result, Err(Error::Evidence(_))));
    assert!(listing.is_none());
}

#[test]
fn a_generated_loop_name_cannot_be_reused_in_another_component() {
    let source = "pub fn count(x:u8)->u8{let mut i=0u8;while i<x{i+=1;}i}
                  pub fn count_loop(x:u8)->u8{x}";
    let scan = verificable::scan(source, None).unwrap();
    assert_eq!(scan.targets.len(), 2);
    for selected in [true, false] {
        let (result, listing) = inspect::collect(|| {
            if selected {
                verificable::verify_selected(source, None).map(|s| s.report)
            } else {
                verify(source)
            }
        });
        assert!(
            matches!(result, Err(Error::Input(ref reason)) if reason.contains("count_loop")),
            "{result:?}"
        );
        assert!(listing.is_none());
    }
}

#[cfg(not(windows))]
mod lean {
    use super::*;
    use std::collections::BTreeSet;
    use verificable::{
        incremental::{self, Mode},
        inspect::{Declaration, Inspection},
        verify_selected,
    };

    const PACKET: &str = include_str!("../cases/packet.rs");
    const CALLS: &str = include_str!("../cases/call_expressions.rs");

    fn decl<'a>(listing: &'a Inspection, name: &str) -> &'a Declaration {
        let mut matches = listing.declarations.iter().filter(|d| d.name == name);
        let d = matches.next().unwrap_or_else(|| panic!("missing {name}"));
        assert!(matches.next().is_none(), "duplicate {name}");
        d
    }

    fn pre(listing: &Inspection) -> &str {
        decl(listing, "Verificable.Source.increment.pre")
            .value
            .as_deref()
            .unwrap()
    }

    #[test]
    #[ignore = "runs two fresh extractions, audits and kernel replays with hax and Lean"]
    fn packet_tracks_the_real_source_predicates_even_when_the_name_is_unchanged() {
        let ((result, listing), summary) =
            incremental::run(Mode::Reuse, || inspect::collect(|| verify(PACKET)));
        let report = result.unwrap();
        assert_eq!(summary.replayed_now, 2);
        assert_eq!(summary.bypassed, 1);
        assert_eq!((summary.reused, summary.stored), (0, 0));
        let listing = listing.unwrap();
        let correct = decl(&listing, "Verificable.Source.increment.correct");
        assert_eq!(correct.role, "source_correct");
        let prefix = "Verificable.Semantics.Subjects.increment";
        let semantic = decl(&listing, &format!("{prefix}.correct"));
        assert_eq!(semantic.role, "semantic_correct");
        assert!(semantic.ty.contains("Verificable.Semantics.Eval"));
        assert!(semantic.value.is_none() && semantic.goals.is_none());
        assert!(correct.value.is_none() && correct.goals.is_none());
        for part in ["pre", "body", "post"] {
            let name = format!("Verificable.Source.increment.{part}");
            assert!(correct.ty.contains(&name), "{}", correct.ty);
            assert!(correct.dependencies.contains(&name));
            let d = decl(&listing, &name);
            assert_eq!(d.role, format!("source_{part}"));
            assert!(d.value.as_ref().unwrap().contains("fun"));
            if part != "pre" {
                assert!(d.value.as_ref().unwrap().contains("Verificable.Source.add"));
                assert!(d.dependencies.iter().any(|n| n == "Verificable.Source.add"));
            }
            let eq = decl(&listing, &format!("{name}_eq"));
            assert_eq!(eq.role, format!("source_{part}_eq"));
            assert!(eq.ty.contains(&name));
            assert!(eq.dependencies.contains(&name));
            let ast = format!("{prefix}.{part}");
            let tree = decl(&listing, &ast);
            assert_eq!(tree.role, format!("semantic_{part}"));
            assert!(tree.ty.contains("Verificable.Semantics.Expr"));
            assert!(tree.value.is_some());
            assert!(semantic.dependencies.contains(&ast));
            let compile = decl(&listing, &format!("{ast}_compile"));
            assert_eq!(compile.role, format!("semantic_{part}_compile"));
            assert!(compile.ty.contains(&name));
            let iff = decl(&listing, &format!("{ast}_iff"));
            assert_eq!(iff.role, format!("semantic_{part}_iff"));
            assert!(iff.ty.contains("Verificable.Semantics.Eval"));
            assert!(iff.ty.contains("subject.increment"));
            assert!(
                iff.dependencies
                    .iter()
                    .any(|name| name == "Verificable.Semantics.Outcome.toRustM")
            );
        }
        assert!(pre(&listing).contains("255"), "{}", pre(&listing));
        assert!(
            !listing.declarations.iter().any(|d| {
                d.name.contains("valid_length.pre") || d.name.ends_with(".calls.proof")
            })
        );
        for theorem in &report.theorems {
            let inspected = decl(&listing, &theorem.name);
            assert_eq!(inspected.goals, Some(theorem.conditions));
            assert_eq!(inspected.role, "spec_proof");
        }
        let json = serde_json::to_value(correct).unwrap();
        assert_eq!(json["type"], correct.ty);
        assert!(json["value"].is_null() && json["goals"].is_null());
        println!("{}\n{}", correct.ty, pre(&listing));
        let changed = PACKET.replacen("x < 255", "x < 254", 1);
        let (result, second) = inspect::collect(|| verify_selected(&changed, Some("increment")));
        assert_eq!(result.unwrap().theorems.len(), 1);
        let second = second.unwrap();
        assert!(pre(&second).contains("254"), "{}", pre(&second));
        assert_ne!(pre(&listing), pre(&second));
        let ast = format!("{prefix}.pre");
        for (claims, bound) in [(&listing, "255"), (&second, "254")] {
            assert!(decl(claims, &ast).value.as_ref().unwrap().contains(bound));
        }
        assert!(second.declarations.iter().all(|d| d.target == "increment"));
        println!("{}", pre(&second));
    }

    #[test]
    #[ignore = "runs a fresh extraction, audit and kernel replays with hax and Lean"]
    fn relay_keeps_call_obligations_separate() {
        let (result, listing) = inspect::collect(|| verify_selected(CALLS, Some("relay")));
        let selection = result.unwrap();
        let listing = listing.unwrap();
        let spec = decl(&listing, "subject.relay.spec.proof");
        let calls = decl(&listing, "subject.relay.calls.proof");
        assert!(spec.ty.contains("subject.relay.spec"));
        assert!(calls.ty.contains("subject.relay.calls"));
        assert_eq!((spec.role, calls.role), ("spec_proof", "calls_proof"));
        let combined = selection
            .theorems
            .iter()
            .find(|t| t.name == spec.name)
            .unwrap();
        assert_eq!(
            combined.conditions,
            spec.goals.unwrap() + calls.goals.unwrap()
        );
        assert_eq!(
            combined.axioms.iter().collect::<BTreeSet<_>>(),
            spec.axioms
                .iter()
                .chain(&calls.axioms)
                .collect::<BTreeSet<_>>(),
        );
        assert!(
            !listing
                .declarations
                .iter()
                .any(|d| d.name == "subject.small.calls.proof")
        );
        assert!(
            decl(&listing, "subject.relay.calls")
                .dependencies
                .iter()
                .any(|name| name == "subject.small.pre")
        );
        for d in [spec, calls] {
            println!(
                "{} {} goals={:?} axioms={:?}",
                d.name, d.ty, d.goals, d.axioms
            );
        }
    }

    #[test]
    #[ignore = "runs hax and Lean for two proof components including an open goal"]
    fn a_later_open_goal_suppresses_the_first_component() {
        let broken = PACKET.replace("length < 4097", "length < 4096");
        let ((result, listing), summary) = incremental::run(Mode::Reuse, || {
            inspect::collect(|| verify_selected(&broken, None))
        });
        assert!(matches!(result, Err(Error::OpenGoals { .. })), "{result:?}");
        assert_eq!(summary.replayed_now, 1);
        assert_eq!(summary.bypassed, 2);
        assert!(listing.is_none());
    }

    #[test]
    #[ignore = "checks a proof failure carried inside a test report"]
    fn failed_test_proof_discards_already_inspected_components() {
        let source = "pub fn keep(n:u8)->u8{n} pub fn overflow(n:u8)->u8{n+1}";
        let tester = verificable::testing::Tester {
            prove: true,
            ..Default::default()
        };
        let ((result, listing), summary) = incremental::run(Mode::Reuse, || {
            inspect::collect(|| tester.test(source, None))
        });
        let report = result.unwrap();
        assert_eq!(report.exit_code(), 1);
        assert!(matches!(report.error, Some(Error::OpenGoals { .. })));
        assert_eq!(summary.replayed_now, 1);
        assert_eq!(summary.reused, 0);
        assert!(listing.is_none());
    }

    #[test]
    #[ignore = "runs hax and Lean with an open call obligation"]
    fn an_unproved_call_never_starts_the_inspection_stage() {
        // relay still returns n, but small now receives values above 10.
        let outside = CALLS.replacen("#[hax_lib::requires(n <= 10)]", "", 1);
        let scratch = verificable::Workspace::create(None).unwrap();
        let keep = scratch.dir().join("proof");
        let verifier = verificable::Verifier {
            keep: Some(keep.clone()),
            ..Default::default()
        };
        let (result, listing) =
            inspect::collect(|| verifier.verify_selected(&outside, Some("relay")));
        let Err(Error::OpenGoals { diagnostic }) = result else {
            panic!("expected an open relay.calls obligation, got {result:?}");
        };
        assert!(diagnostic.contains("VERIFICABLE CLOSED relay "));
        assert!(diagnostic.contains("VERIFICABLE GOALS relay.calls "));
        assert!(!diagnostic.contains("VERIFICABLE CLOSED relay.calls "));
        assert!(listing.is_none());
        for file in [
            "inspect.log",
            "proofs/lean/Inspect.lean",
            "proofs/lean/Inspect.names",
        ] {
            assert!(!keep.join(file).exists(), "unexpected {file}");
        }
    }

    #[test]
    #[ignore = "runs hax, Lean and kernel replays for a method wrapper"]
    fn inspecting_a_method_keeps_partial_coverage() {
        let source = concat!(
            include_str!("../cases/reading.rs"),
            "\npub fn skipped<T>(x:T)->T{x}\n"
        );
        let (result, listing) = inspect::collect(|| verify_selected(source, None));
        let selected = result.unwrap();
        assert_eq!(selected.scan.scope, verificable::Scope::Partial);
        let target = &selected.scan.targets[0].extracted;
        let listing = listing.unwrap();
        assert!(listing.declarations.iter().all(|d| &d.target == target));
        let layout = format!("Verificable.Source.layout_{target}");
        assert_eq!(decl(&listing, &layout).role, "source_layout");
        assert_eq!(
            decl(&listing, "subject.Reading.get").role,
            "extracted_method"
        );
    }

    #[test]
    #[ignore = "runs hax, Lean and kernel replays for a conditional call"]
    fn conditional_call_includes_the_two_abstracted_definitions_and_equality() {
        let (result, listing) = inspect::collect(|| verify_selected(CALLS, Some("bounded")));
        result.unwrap();
        let listing = listing.unwrap();
        let eq = decl(&listing, "Verificable.Source.bounded.calls_eq");
        for part in ["extractedCalls", "sourceCalls"] {
            let name = format!("Verificable.Source.bounded.{part}");
            assert!(eq.dependencies.contains(&name));
            assert!(decl(&listing, &name).value.is_some());
        }
        assert!(
            decl(&listing, "subject.bounded.calls.proof")
                .goals
                .is_some()
        );
    }

    #[test]
    #[ignore = "runs hax, Lean and kernel replays for a loop"]
    fn loop_includes_the_kernel_definitions_used_by_the_body() {
        let source = "#[hax_lib::ensures(|r| r == x)] pub fn count(x: u8) -> u8 {
            let mut i = 0u8; while i < x { i += 1; } i
        }";
        let (result, listing) = inspect::collect(|| verify(source));
        result.unwrap();
        let listing = listing.unwrap();
        for name in ["subject.count_loop", "subject.count_loop.body"] {
            assert!(decl(&listing, name).value.is_some());
        }
    }
}
