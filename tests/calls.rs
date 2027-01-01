use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan, scan_with_calls};

const HELPER: &str = "fn limit(x:u8)->u8 { if x > 10 { 10 } else { x } }";
const CALLER: &str = "pub fn fit(x:u8)->u8 { limit(x) }";
const POST: &str = "#[hax_lib::ensures(|r| r <= 10)]";

// A zero timeout stops at the first tool, after writing the checked projection.
fn projection(src: &str) -> String {
    let temp = verificable::Workspace::create(None).unwrap();
    let keep = temp.dir().join("evidence");
    let verifier = Verifier {
        keep: Some(keep.clone()),
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    assert!(matches!(
        verifier.verify_selected(src, None),
        Err(Error::Timeout("hax"))
    ));
    let exact: serde_json::Value =
        serde_json::from_slice(&fs::read(keep.join("selection.json")).unwrap()).unwrap();
    assert_eq!(exact, scan_with_calls(src, None).unwrap().json());
    fs::read_to_string(keep.join("src/lib.rs")).unwrap()
}

#[test]
fn selects_and_preserves_both_contracts_in_either_order() {
    let limit = format!("#[hax_lib::ensures(|r| r <= x)]\r\n{HELPER}");
    let fit = format!("/// 선택\r\n#[hax_lib::requires(x > 0)]\r\n{POST}\r\n{CALLER}");
    for (first, second) in [(&fit, &limit), (&limit, &fit)] {
        let src = format!(
            "\u{feff}// 🦀\r\n{first}\r\n// gap\r\n{second}\r\n#[cfg(test)] mod tests {{}}\r\n"
        );
        let inventory = scan(&src, None).unwrap();
        assert!(inventory.blockers.is_empty(), "{inventory:?}");
        assert_eq!(inventory.scope, Scope::File);
        assert_eq!(inventory.targets.len(), 2);
        for (target, item) in inventory.targets.iter().zip([first, second]) {
            assert_eq!(&src[target.start..target.end], item);
            assert_eq!(target.mode, Mode::Contracts);
            assert_eq!(target.requires, target.name == "fit");
            assert!(target.method.is_none());
        }
        assert_eq!(projection(&src), src);
        assert_eq!(plan(&src, Some("fit")).unwrap(), plan(&src, None).unwrap());
        assert_eq!(
            plan(&src, Some("limit")).unwrap(),
            [("limit".into(), Mode::Contracts)]
        );
        assert!(verificable::verification_mode(&src).is_err());
    }
}

#[test]
fn plain_calls_get_two_panic_checks_and_keep_the_call_expression() {
    let helper = "fn choose(n:u32, flag:bool)->u32 { if flag { n } else { 0 } }";
    let caller = "fn call(flag:bool, x:u32)->u32 { choose(/* ordered */ x, flag) }";
    let src = format!("{caller}\n{helper}");
    let annotation = "#[hax_lib::ensures(|verificable_result| true)]\n";
    assert_eq!(
        projection(&src),
        format!("{annotation}{caller}\n{annotation}{helper}")
    );
    assert_eq!(
        plan(&src, None).unwrap(),
        [
            ("call".into(), Mode::PanicFreedom),
            ("choose".into(), Mode::PanicFreedom),
        ]
    );
}

fn rejected(src: &str) {
    let inventory = scan(src, None).unwrap();
    assert!(
        !inventory.blockers.is_empty() || inventory.targets.iter().all(|t| t.name != "fit"),
        "{src}: {inventory:?}"
    );
    assert!(plan(src, Some("fit")).is_err(), "{src}");
}

#[test]
fn excludes_bad_types_indirect_calls_and_shadowing() {
    rejected(
        "fn limit(flag:bool,n:u8)->u8{if flag {n} else {0}}
         fn fit(n:u8,flag:bool)->u8{limit(n,flag)}",
    );
    for caller in [
        "fn fit(x:u16)->u8 { limit(x) }",
        "fn fit(x:u8)->bool { limit(x) }",
        "fn fit(x:u8)->u8 { limit() }",
        "fn fit(x:u8)->u8 { limit(x,x) }",
        "fn fit(x:u8)->u8 { limit(missing) }",
        "fn fit(x:u8)->u8 { limit(0u16) }",
        "fn fit(x:u8)->u8 { limit(true) }",
        "fn fit(x:u8)->u8 { limit(x == 0) }",
        "fn fit(x:u8)->u8 { limit(limit(x) == 0) }",
        "fn fit(x:u8)->u8 { let y = true; limit(y) }",
        "fn fit(x:u8)->bool { limit(x) && true }",
        "fn fit(x:u8)->u8 { if limit(x) { 0 } else { x } }",
        "fn fit(x:u8)->u8 { limit(x) + limit }",
        "fn fit(x:u8)->u8 { let y = limit(x); let limit = x; limit(y) }",
        "fn fit(x:u8)->u8 { self::limit(x) }",
        "fn fit(x:u8)->u8 { Trait::limit(x) }",
        "fn fit(x:u8)->u8 { x.limit() }",
        "fn fit(x:u8)->u8 { (limit)(x) }",
        "fn fit(x:u8)->u8 { limit::<u8>(x) }",
        "fn fit(x:u8)->u8 { limit(#[cfg(unix)] x) }",
        "fn fit(x:u8)->u8 { let limit = x; limit(x) }",
        "fn fit(limit:u8,x:u8)->u8 { limit(x) }",
        "fn fit(x:u8,x:u8)->u8 { limit(x) }",
        "fn fit(x:&u8)->u8 { limit(x) }",
        "fn fit<T>(x:T)->u8 { limit(x) }",
        "pub(super) fn fit(x:u8)->u8 { limit(x) }",
    ] {
        rejected(&format!("{HELPER}\n{caller}"));
    }
}

#[test]
fn cannot_resolve_calls_through_other_items_or_cycles() {
    for item in [
        "mod elsewhere;",
        "use elsewhere::limit;",
        "use elsewhere::item as limit;",
        "use elsewhere::*;",
        "type u8 = u16;",
        "trait Other { fn limit(x:u8)->u8; }",
        "const limit:u8=0;",
        "static limit:u8=0;",
        "extern \"C\" { fn limit(x:u8)->u8; }",
        "fn limit(x:u8)->u8 { x }",
        "fn r#limit(x:u8)->u8 { x }",
        "#[cfg(any())] fn limit(x:u8)->u8 { x }",
        "make_functions!();",
    ] {
        rejected(&format!("{item}\n{HELPER}\n{CALLER}"));
    }
    for helper in [
        "",
        "fn limit(x:u8)->u8 { fit(x) }",
        "fn limit(x:u8)->u8 { limit(x) }",
        "fn limit(x:u8)->u8 { x + external }",
        "fn limit(x:u8,x:u8)->u8 { x }",
        "unsafe fn limit(x:u8)->u8 { x }",
        "#[cfg(unix)] fn limit(x:u8)->u8 { x }",
        "pub(super) fn limit(x:u8)->u8 { x }",
    ] {
        rejected(&format!("{helper}\n{CALLER}"));
    }
    rejected("fn fit(x:u8)->u8 { fit(x) }");
}

#[test]
fn rejects_missing_contracts_assumptions_or_calls_inside_contracts() {
    for source in [
        format!("{POST}{HELPER} {CALLER}"),
        format!("{HELPER} {POST}{CALLER}"),
        format!("#[hax_lib::requires(x < 255)] {HELPER} {POST}{CALLER}"),
        format!("{POST}{HELPER} #[hax_lib::requires(x < 255)] {CALLER}"),
        format!("{POST}{HELPER} #[hax_lib::ensures(|r| r == limit(x))] {CALLER}"),
        format!("{POST}{HELPER} #[hax_lib::ensures(|r| r == limit)] {CALLER}"),
        format!("{POST}{HELPER} #[hax_lib::requires(false)] {POST}{CALLER}"),
    ] {
        assert!(plan(&source, None).is_err(), "{source}");
        assert!(plan(&source, Some("fit")).is_err(), "{source}");
    }
}

#[test]
fn registered_pair_fails_closed_when_a_target_or_contract_is_lost() {
    let expected = [("fit", Mode::Contracts), ("limit", Mode::Contracts)];
    let verifier = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    for source in [
        format!("{POST}{CALLER}"),
        format!("{POST}{HELPER}"),
        format!("{HELPER} {CALLER}"),
        format!("{POST}{HELPER} {CALLER}"),
        format!("{HELPER} {POST}{CALLER}"),
        format!("{POST}{HELPER} #[hax_lib::requires(x > 0)] {POST}{CALLER}"),
        format!("{POST}{HELPER} {POST}fn fit(x:u16)->u8 {{ limit(x) }}"),
    ] {
        assert!(
            matches!(
                verifier.verify_pinned_scope(&source, None, &expected, Scope::File, &[]),
                Err(Error::Input(_))
            ),
            "{source}"
        );
    }
}

#[path = "../cases/chain.rs"]
mod chain;
#[path = "../cases/call_expressions.rs"]
mod expressions;

const CHAIN: &str = include_str!("../cases/chain.rs");
const EXPRESSIONS: &str = include_str!("../cases/call_expressions.rs");

#[test]
fn every_byte_in_the_call_examples_has_the_expected_result() {
    for n in 0..=u8::MAX {
        let cap = n.min(10);
        assert_eq!(chain::quote(n), cap);
        assert_eq!(expressions::twice(n), 2 * cap);
        assert_eq!(expressions::combined(n), 2 * cap);
        assert_eq!(expressions::bounded(n), cap);
        assert!(expressions::accepts(n));
        if n <= 10 {
            assert_eq!(expressions::relay(n), n);
        }
        if n < 10 {
            assert_eq!(expressions::next(n), n + 1);
        }
    }
}

#[test]
fn a_root_includes_its_transitive_contracts_and_no_unrelated_proofs() {
    let extra = format!("{CHAIN}\n{POST} fn unrelated(n:u8)->u8 {{ n }}");
    for (root, names) in [
        ("quote", &["cap", "price", "quote"][..]),
        ("price", &["cap", "price"][..]),
        ("cap", &["cap"][..]),
    ] {
        let graph = scan_with_calls(&extra, Some(root)).unwrap();
        assert!(graph.blockers.is_empty(), "{graph:?}");
        assert_eq!(graph.scope, Scope::Function);
        assert_eq!(graph.root.as_deref(), Some(root));
        assert_eq!(graph.excluded.len(), 4 - names.len());
        let expected: Vec<_> = names.iter().map(|n| (*n, Mode::Contracts)).collect();
        graph
            .validate_pinned_scope(&expected, Scope::Function, &[])
            .unwrap();
        if names.len() > 1 {
            assert!(
                graph
                    .validate_pinned_scope(&expected[1..], Scope::Function, &[])
                    .is_err()
            );
        }
        assert!(
            graph
                .targets
                .iter()
                .map(|t| t.name.as_str())
                .eq(names.iter().copied())
        );
        assert_eq!(graph.calls.len(), names.len() - 1);
        for pair in names.windows(2) {
            let site = &graph.calls[pair[1]][0];
            assert_eq!(site.callee, pair[0]);
            assert_eq!(site.forwarding, Some(vec![0]));
            assert_eq!(extra[site.range.clone()], format!("{}(n)", pair[0]));
        }
    }
    let plain = "pub fn cap(n:u8)->u8{if n>10{10}else{n}}
                 pub fn price(n:u8)->u8{cap(n)}
                 pub fn quote(n:u8)->u8{price(n)}";
    for root in [None, Some("quote")] {
        let graph = scan_with_calls(plain, root).unwrap();
        assert_eq!(
            graph.scope,
            if root.is_some() {
                Scope::Function
            } else {
                Scope::File
            }
        );
        assert_eq!(graph.targets.len(), 3);
        assert!(graph.targets.iter().all(|t| t.mode == Mode::PanicFreedom));
        assert_eq!(graph.json()["calls"].as_array().unwrap().len(), 2);
        assert!(graph.contracts.is_empty());
        assert_eq!(graph.json()["verified"], false);
        assert!(graph.blockers.is_empty());
    }
}

#[test]
fn nested_and_repeated_sites_keep_source_bytes_and_argument_order() {
    let src = format!("\u{feff}// 🦀\r\n{}", EXPRESSIONS.replace('\n', "\r\n"));
    let graph = scan_with_calls(&src, Some("twice")).unwrap();
    assert!(graph.blockers.is_empty(), "{graph:?}");
    assert_eq!(graph.targets.len(), 3);
    assert_eq!(graph.calls.len(), 1);
    assert_eq!(graph.contracts.len(), 3);
    let contract = &graph.contracts["small"];
    let guard = contract.requires.clone().unwrap();
    assert_eq!(&src[guard.clone()], "#[hax_lib::requires(n < 11)]");
    assert_eq!(
        &src[contract.ensures.clone()],
        "#[hax_lib::ensures(|r| r == n)]"
    );
    assert_eq!(
        graph.json()["contracts"]["small"]["requires"]["start"],
        guard.start
    );
    assert!(graph.contracts["cap"].requires.is_none());
    assert!(!graph.contracts.contains_key("relay"));
    let sites = &graph.calls["twice"];
    assert_eq!(sites.len(), 4);
    for (i, site) in sites.iter().enumerate() {
        let small = i % 2 == 1;
        assert_eq!(
            &src[site.range.clone()],
            if small { "small(cap(n))" } else { "cap(n)" }
        );
        assert_eq!(
            &src[site.arguments[0].clone()],
            if small { "cap(n)" } else { "n" }
        );
        assert_eq!(graph.json()["calls"][i]["requires"], small);
        assert!(site.forwarding.is_none());
    }
    assert!(sites[0].range.end < sites[2].range.start);
    assert_eq!(projection(&src), src);
    let diamond = "fn top(x:u8,y:u8)->bool { left(x) == right(y) }
                   fn right(b:u8)->u8 { leaf(b) }
                   fn left(a:u8)->u8 { leaf(a) }
                   fn leaf(n:u8)->u8 { n }";
    let graph = scan_with_calls(diamond, Some("top")).unwrap();
    assert_eq!(graph.targets.len(), 4);
    assert_eq!(graph.calls["top"].len(), 2);
    assert_eq!(graph.calls["left"][0].callee, "leaf");
    assert_eq!(graph.calls["right"][0].callee, "leaf");
}

#[test]
fn cycle_and_missing_dependency_exclude_their_callers_without_erasing_a_leaf() {
    for edge in ["first(n)", "missing(n)", "other::leaf(n)", "leaf(true)"] {
        let src = format!(
            "fn first(n:u8)->u8 {{ second(n) }}
                           fn second(n:u8)->u8 {{ if n == 0 {{ leaf(n) }} else {{ {edge} }} }}
                           fn third(n:u8)->u8 {{ first(n) + leaf(n) }}
                           fn leaf(n:u8)->u8 {{ n }}"
        );
        let graph = scan_with_calls(&src, None).unwrap();
        assert_eq!(graph.scope, Scope::Partial);
        assert!(graph.calls.is_empty());
        assert_eq!(
            plan(&src, None).unwrap(),
            [("leaf".into(), Mode::PanicFreedom)]
        );
        for root in ["first", "second", "third"] {
            assert!(plan(&src, Some(root)).is_err(), "{edge}");
        }
    }
}

#[test]
fn long_paths_and_a_cycle_below_the_root_use_the_same_closure() {
    // Declare the root first so a single scan over the definitions cannot
    // assume that any of its dependencies have already been resolved.
    let mut src = String::new();
    for i in (1..512).rev() {
        src.push_str(&format!("fn f{i}(x:u8)->u8{{f{}(x)}}\n", i - 1));
    }
    for (tail, count) in [("x", 512), ("f127(x)", 0)] {
        let text = format!("{src}fn f0(x:u8)->u8{{{tail}}}");
        let graph = scan_with_calls(&text, Some("f511")).unwrap();
        assert_eq!(graph.targets.len(), count);
        assert_eq!(graph.calls.len(), count.saturating_sub(1));
        assert_eq!(graph.blockers.is_empty(), count != 0);
    }
}

#[test]
fn explicit_selection_copies_the_exact_root_and_required_definitions() {
    let temp = verificable::Workspace::create(None).unwrap();
    let keep = temp.dir().join("selected");
    let verifier = Verifier {
        keep: Some(keep.clone()),
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    let root = Some("next");
    let graph = scan_with_calls(EXPRESSIONS, root).unwrap();
    assert_eq!(graph.targets.len(), 2);
    let expected: String = graph
        .targets
        .iter()
        .map(|t| format!("{}\n", &EXPRESSIONS[t.start..t.end]))
        .collect();
    assert!(matches!(
        verifier.verify_selected(EXPRESSIONS, root),
        Err(Error::Timeout("hax"))
    ));
    assert_eq!(
        fs::read_to_string(keep.join("src/lib.rs")).unwrap(),
        expected
    );
    let exact: serde_json::Value =
        serde_json::from_slice(&fs::read(keep.join("selection.json")).unwrap()).unwrap();
    assert_eq!(exact, graph.json());
    assert_eq!(exact["root"], "next");
    assert_eq!(exact["calls"][0]["requires"], true);
}

#[test]
fn cli_distinguishes_the_call_inventory_from_checked_proof_evidence() {
    let temp = verificable::Workspace::create(None).unwrap();
    let path = temp.dir().join("expr.rs");
    let run = |args: &[&str], exit| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .arg("verificable")
            .args(args)
            .args(["--json", "--function", "combined"])
            .arg(&path)
            .env("PATH", temp.dir())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["verified"], false);
        assert_eq!(value["root"], "combined");
        assert_eq!(value["contracts"].as_object().unwrap().len(), 4);
        let sites = value["calls"].as_array().unwrap();
        assert_eq!(sites.len(), 5);
        assert_eq!(sites.iter().filter(|s| s["requires"] == true).count(), 3);
        assert!(
            sites
                .iter()
                .all(|s| s.get("mapping").is_none() && s.get("domain").is_none())
        );
        value
    };
    fs::write(&path, EXPRESSIONS).unwrap();
    let expected = scan_with_calls(EXPRESSIONS, Some("combined")).unwrap();
    assert_eq!(run(&["scan"], 0), expected.json());
    let invalid = EXPRESSIONS.replace("requires(n < 11)", "requires(false)");
    fs::write(&path, invalid).unwrap();
    let refusal = run(&[], 2);
    assert!(!refusal["blockers"].as_array().unwrap().is_empty());
    assert!(refusal["theorems"].as_array().unwrap().is_empty());
    assert_eq!(refusal["replayed"], 0);
}

#[test]
fn old_failure_tokens_still_replay_as_tests_after_a_caller_becomes_provable() {
    use verificable::testing::{Status, Tester};
    let root = Some("quote");
    let broken = CHAIN.replace("n > 10 { 10 }", "n > 11 { 11 }");
    let default = Tester::default().test(&broken, root).unwrap();
    assert!(
        default
            .targets
            .iter()
            .all(|t| t.status == Status::ProofRequired)
    );
    assert!(
        default
            .targets
            .iter()
            .map(|t| t.name.as_str())
            .eq(["cap", "price", "quote"])
    );
    let mut tester = Tester {
        replay: Some("v1-0b".into()),
        ..Tester::default()
    };
    let failure = tester.test(&broken, root).unwrap();
    assert_eq!(failure.exit_code(), 7);
    assert_eq!(failure.targets.len(), 1);
    assert_eq!(failure.targets[0].name, "quote");
    let evidence = &failure.json()["targets"][0]["failure"];
    assert_eq!(evidence["input"]["n"], "11");
    assert_eq!(evidence["result"], "11");
    assert_eq!(evidence["replay"], "v1-0b");
    let fixed = tester.test(CHAIN, root).unwrap();
    // Passing one recording cannot establish that the whole test passed.
    assert_eq!(fixed.targets[0].status, Status::Incomplete);
    assert_eq!(fixed.exit_code(), 8);
    assert_eq!(fixed.targets[0].methods[0].inputs, 1);
    assert!(fixed.targets[0].failure.is_none());
    assert_eq!(fixed.json()["verified"], false);
    assert!(!fixed.file_verified);
    tester.prove = true;
    assert!(matches!(tester.test(CHAIN, root), Err(Error::Input(_))));
}

#[test]
fn named_test_registrations_also_require_headers_for_unannotated_dependencies() {
    use verificable::testing::{Pin, Tester};
    let source = "fn other(n:u8)->u8{n}
                  fn cap(n:u8)->u8{n}
                  fn price(n:u8)->u8{cap(n)}
                  fn quote(n:u8)->u8{price(n)}";
    let tester = Tester::default();
    let plan = tester.plan(source, Some("quote")).unwrap();
    assert!(
        plan.targets
            .iter()
            .map(|t| t.name.as_str())
            .eq(["cap", "price", "quote"])
    );
    let only_root = [Pin {
        name: "quote",
        methods: &[],
        header: "fn quote(n:u8)->u8{",
        uses: &[],
    }];
    assert!(
        matches!(tester.check_registered(source, Some("quote"), &only_root),
        Err(Error::Input(reason)) if reason.contains("cap"))
    );
}

#[test]
fn a_method_with_the_same_result_as_a_supported_branch_stays_out_of_the_call_graph() {
    let source = include_str!("../cases/chain.rs");
    let methods = source.replace("if n > 10 { 10 } else { n }", "n.clamp(0, 10)");
    assert_ne!(methods, source);
    for input in [
        methods.clone(),
        methods
            .lines()
            .filter(|line| !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n"),
    ] {
        let graph = scan_with_calls(&input, Some("quote")).unwrap();
        assert!(!graph.blockers.is_empty(), "{graph:?}");
        assert!(graph.calls.is_empty());
        assert!(graph.targets.is_empty());
        assert!(graph.excluded.iter().any(|t| t.name == "cap"));
    }
}

#[test]
fn exclusions_explain_unresolved_calls_and_cycles() {
    for (source, why) in [
        (
            format!("use elsewhere::other; {HELPER} {CALLER}"),
            "imports",
        ),
        (CALLER.replace("limit(x)", "other::limit(x)"), "unqualified"),
        (CALLER.to_owned(), "cannot resolve limit"),
        (CALLER.replace("limit(x)", "fit(x)"), "termination proof"),
    ] {
        let graph = scan_with_calls(&source, Some("fit")).unwrap();
        assert!(!graph.blockers.is_empty());
        assert!(graph.calls.is_empty());
        let target = graph.excluded.iter().find(|e| e.name == "fit").unwrap();
        assert!(target.reason.contains(why), "{target:?}");
    }
}

/// Run explicitly with the proof toolchain and the pinned dependencies.
/// Only an exhausted proof search is expected for the bad variants. A
/// compiler error, broken correspondence or tool error fails this test.
#[test]
#[ignore = "uses hax and Lean for every positive and negative variant"]
fn complete_chain_and_reachable_domains_with_lean() {
    let verify = |src: &str, root, expected: &str| {
        let start = std::time::Instant::now();
        let result = Verifier::default().verify_selected(src, root);
        eprintln!("hax and Lean for {expected} took {:.2?}", start.elapsed());
        result
    };
    let result = verify(CHAIN, Some("quote"), "the chain").unwrap();
    assert_eq!(result.scan.scope, Scope::Function);
    assert!(result.theorems.iter().map(|t| t.name.as_str()).eq([
        "subject.cap.spec.proof",
        "subject.price.spec.proof",
        "subject.quote.spec.proof",
    ]));
    let effects = verify(EXPRESSIONS, None, "nested calls").unwrap();
    assert_eq!(effects.theorems.len(), 8);
    assert_eq!(effects.scan.scope, Scope::File);
    let swapped = include_str!("../cases/calls.rs").replace("choose(y, x)", "choose(x, y)");
    let outside = EXPRESSIONS.replace("#[hax_lib::requires(n <= 10)]", "");
    let repeated = format!(
        "{EXPRESSIONS}
        #[hax_lib::ensures(|r| r == n)]
        pub fn repeated(n:u8) -> u8 {{
            let x = small(cap(n));
            if x == 10 {{ small(n) }} else {{ n }}
        }}"
    );
    for (root, open, changed) in [
        (
            "quote",
            "quote",
            CHAIN.replace("n > 10 { 10 }", "n > 11 { 11 }"),
        ),
        ("quote", "cap", CHAIN.replacen("r <= n", "r < 10", 1)),
        (
            "quote",
            "price",
            CHAIN.replace("r <= n)]\npub fn price", "r < 10)]\npub fn price"),
        ),
        ("forward", "forward", swapped),
        // The relay's ordinary postcondition is true even outside the
        // helper's domain. Only the additional call obligation fails.
        ("relay", "relay.calls", outside),
        ("repeated", "repeated.calls", repeated),
    ] {
        let result = verify(&changed, Some(root), &format!("an open {open} obligation"));
        let Err(error @ Error::OpenGoals { diagnostic }) = &result else {
            panic!("expected open goals for {open}, got {result:?}");
        };
        let (function, kind) = open
            .strip_suffix(".calls")
            .map_or((open, "spec"), |name| (name, "calls"));
        assert_eq!(
            error.open_obligations(),
            Some(vec![(function.into(), kind.into())]),
            "{open}"
        );
        if open != root {
            assert!(diagnostic.contains(&format!("VERIFICABLE CLOSED {root} ")));
        }
    }
}

#[test]
#[ignore = "uses hax and Lean for multiple simultaneous failures"]
fn distinct_open_declarations_keep_their_own_proof_locations() {
    let source = format!(
        "{}
        #[hax_lib::requires(n < 11)]
        #[hax_lib::ensures(|r| r == n)]
        pub fn small(n: u8) -> u8 {{ n }}
        #[hax_lib::ensures(|r| r < 10)]
        pub fn relay(n: u8) -> u8 {{
            if n == 0 {{ quote(n) }} else {{ small(n) }}
        }}
        #[hax_lib::ensures(|r| r < n)]
        pub fn unrelated(n: u8) -> u8 {{ n }}",
        CHAIN.replace("r <= n", "r < 10")
    );
    let result = Verifier::default().verify_selected(&source, Some("relay"));
    let Err(error @ Error::OpenGoals { .. }) = &result else {
        panic!("expected multiple open declarations, got {result:?}");
    };
    assert_eq!(
        error.open_obligations(),
        Some(vec![
            ("cap".into(), "spec".into()),
            ("price".into(), "spec".into()),
            ("relay".into(), "spec".into()),
            ("relay".into(), "calls".into()),
        ])
    );
}
