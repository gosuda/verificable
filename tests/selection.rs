use std::{fs, process::Command, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan};

const PURE: &str = "pub fn pick(x: u8) -> u8 { if x < 255 { x + 1 } else { x } }";
const POST: &str = "#[hax_lib::ensures(|r| r >= x)]";

#[test]
fn exact_original_byte_ranges_survive_bom_unicode_docs_and_comments() {
    for bom in ["", "\u{feff}"] {
        let item = format!("/// α\r\n{POST}\r\n{PURE}");
        let src = format!("{bom}// 🦀 fn pick\r\nuse v::Other;\r\n{item}\nmod tests {{}}");
        let scan = scan(&src, None).unwrap();
        assert_eq!(scan.scope, Scope::Partial);
        assert!(scan.blockers.is_empty(), "{scan:?}");
        assert_eq!(scan.excluded.len(), 2);
        let t = &scan.targets[0];
        assert_eq!(t.line, 3);
        assert_eq!(&src[t.start..t.end], item);
        assert_eq!(t.mode, Mode::Contracts);
    }
}

#[test]
fn lexical_closure_is_required_for_body_and_contract() {
    for item in [
        "fn f(x: u8) -> u8 { x + k }",
        "fn f(x: u8) -> u8 { let k = k; k }",
        "fn f(x: u8) -> u8 { let y = { let k = x; k }; k }",
        "fn f(x: u8) -> u8 { k(x) }",
        "#[hax_lib::ensures(|r| r == k)] fn f(x: u8) -> u8 { x }",
        "#[hax_lib::ensures(|k| k == x)] fn f(x: u8) -> u8 { k }",
        "#[hax_lib::requires(k > 0)] #[hax_lib::ensures(|r| true)] fn f(x: u8) -> u8 { x }",
        "#[cfg(unix)] fn f(x: u8) -> u8 { x }",
        "#[inline] fn f(x: u8) -> u8 { x }",
        "pub(super) fn f(x: u8) -> u8 { x }",
    ] {
        let src = format!("const k: u8 = 0; {item}");
        assert!(plan(&src, Some("f")).is_err(), "{src}");
        assert!(plan(&src, None).is_err(), "{src}");
    }
    let good = "fn f(x: u8) -> u8 { let k = x; if k == 0 { k } else { x } }";
    assert_eq!(
        plan(good, None).unwrap(),
        [("f".into(), Mode::PanicFreedom)]
    );
}

#[test]
fn reject_shadowing_ambiguous_items_and_skipped_contracts() {
    for other in [
        "use foo::{X, Y as u8};",
        "use foo::*;",
        "mod hax_lib {}",
        "type r#u8 = u32;",
        "#[cfg(any())] fn pick(x:u8) -> u8 { 0 }",
        "fn r#pick(x:u8) -> u8 { 0 }",
        "define_items!();",
        "#[hax_lib::ensures(|_| true)] fn g() {}",
        "#[cfg_attr(unix, hax_lib::ensures(|_| true))] fn g() {}",
        "mod m { #[hax_lib::requires(true)] fn g() {} }",
        "#[ensures(|r| r == x)] fn g(x:u8) -> u8 { x }",
        "#[hax_lib::ensures(|r| r == x)] fn g(x:u8) -> u8 { x }",
        "#![cfg(unix)]",
    ] {
        let src = format!("{other}\n{PURE}");
        for requested in [None, Some("pick")] {
            assert!(plan(&src, requested).is_err(), "{src}");
        }
    }
}

#[test]
fn strict_apis_stay_strict_and_selected_proofs_must_be_nonempty() {
    let source = format!("mod unrelated;\n{PURE}\nfn g(y:u8)->u8 {{y}}");
    let settings = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    assert!(matches!(settings.verify(&source), Err(Error::Input(_))));
    assert!(matches!(
        settings.verify_contracts(&source),
        Err(Error::Input(_))
    ));
    assert_eq!(
        plan(&source, Some("pick")).unwrap(),
        [("pick".into(), Mode::PanicFreedom)]
    );
    assert_eq!(scan(&source, Some("pick")).unwrap().scope, Scope::Function);
    assert_eq!(plan(&source, None).unwrap().len(), 2);
    for name in ["missing", "", "Outer::pick"] {
        assert!(matches!(
            settings.verify_selected(&source, Some(name)),
            Err(Error::Input(_))
        ));
    }
    assert!(matches!(
        settings.verify_selected(&source, None),
        Err(Error::Timeout("hax"))
    ));
    assert!(plan("mod other;", None).is_err());
}

#[test]
fn registered_coverage_cannot_shrink_or_gain_an_assumption() {
    let settings = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    let pins = [("pick", Mode::PanicFreedom)];
    let two = format!("{PURE} fn g(x:u8) -> u8 {{ x }}");
    let contracts = format!("{POST} {PURE}");
    let restricted = format!("#[hax_lib::requires(x < 255)] {contracts}");
    let run =
        |source: &str, expected: &[(&str, Mode)]| settings.verify_pinned(source, None, expected);
    for (src, bad) in [
        (PURE, &[][..]),
        (PURE, &[("pick", Mode::Contracts)]),
        (PURE, &[("gone", Mode::PanicFreedom)]),
        (&two, &pins),
        (&two, &[pins[0], pins[0]]),
        (&restricted, &pins),
    ] {
        assert!(matches!(run(src, bad), Err(Error::Input(_))), "{src}");
    }
    assert!(matches!(run(&contracts, &pins), Err(Error::Timeout("hax"))));
    assert!(matches!(
        run(&two, &[("g", Mode::PanicFreedom), pins[0]]),
        Err(Error::Timeout("hax"))
    ));
}

#[test]
fn scoped_registration_preserves_assumptions_and_whole_file_coverage() {
    let controls = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    let packet = include_str!("../cases/packet.rs");
    let excludes_boundary = packet.replace("length < 4097", "length < 4096").replace(
        "#[hax_lib::ensures(|accepted|",
        "#[hax_lib::requires(length != 4096)]\n#[hax_lib::ensures(|accepted|",
    );
    let partial = format!("{packet}\nconst EXTRA:u8=1;");
    let pins = [
        ("valid_length", Mode::Contracts),
        ("increment", Mode::Contracts),
    ];
    let check = |src: &str, scope, conditional: &[&str]| {
        let preflight = scan(src, None)
            .unwrap()
            .validate_pinned_scope(&pins, scope, conditional);
        let proof = controls.verify_pinned_scope(src, None, &pins, scope, conditional);
        match (&preflight, &proof) {
            (Ok(()), Err(Error::Timeout("hax"))) => {}
            (Err(Error::Input(first)), Err(Error::Input(second))) => assert_eq!(first, second),
            _ => panic!("scan and verification disagree: {preflight:?}, {proof:?}"),
        }
        proof
    };
    let allowed = ["increment"];
    for scope in [Scope::File, Scope::Partial] {
        assert!(matches!(
            check(packet, scope, &allowed),
            Err(Error::Timeout("hax"))
        ));
        assert!(
            matches!(check(&excludes_boundary, scope, &allowed), Err(Error::Input(e)) if e.contains("valid_length: new precondition"))
        );
    }
    assert!(
        matches!(check(&partial, Scope::File, &allowed), Err(Error::Input(e)) if e.contains("registered scope file changed to partial"))
    );
    assert!(matches!(
        check(&partial, Scope::Partial, &allowed),
        Err(Error::Timeout("hax"))
    ));
    // A name/mode-only plan contains neither the original scope nor requires.
    assert!(matches!(
        controls.verify_pinned(&excludes_boundary, None, &pins),
        Err(Error::Timeout("hax"))
    ));
    let named = |src: &str, conditional: &[&str]| {
        controls.verify_pinned_scope(
            src,
            Some("valid_length"),
            &pins[..1],
            Scope::Function,
            conditional,
        )
    };
    assert!(matches!(named(&partial, &[]), Err(Error::Timeout("hax"))));
    assert!(matches!(
        named(&excludes_boundary, &[]),
        Err(Error::Input(_))
    ));
    assert!(matches!(
        named(&excludes_boundary, &["valid_length"]),
        Err(Error::Timeout("hax"))
    ));
    assert!(matches!(
        named(packet, &["valid_length"]),
        Err(Error::Timeout("hax"))
    ));
}

#[test]
fn machine_scan_needs_no_toolchain_and_never_claims_a_proof() {
    let temp = verificable::Workspace::create(None).unwrap();
    let file = temp.dir().join("subject.rs");
    let cli = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        c.env("PATH", "").arg("verificable");
        c
    };
    for (source, code) in [(PURE, 0), ("fn", 2), ("mod unrelated;", 2)] {
        fs::write(&file, source).unwrap();
        let output = cli().args(["scan", "--json"]).arg(&file).output().unwrap();
        assert_eq!(output.status.code(), Some(code));
        let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["verified"], false);
        assert_eq!(v["status"], "scan");
        assert_eq!(v["blockers"].as_array().unwrap().is_empty(), code == 0);
    }
    fs::write(&file, format!("mod other; {PURE}")).unwrap();
    for args in [
        vec!["--strict"],
        vec!["--strict", "--function", "pick"],
        vec!["--function", "pick", "--function", "pick"],
        vec!["--function", "missing"],
        vec!["scan", "--verbose"],
        vec!["--json", "--json"],
        vec!["scan", "--keep", "dir"],
    ] {
        let output = cli().args(&args).arg(&file).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    let keep = temp.dir().join("only-pick");
    let output = cli()
        .args(["--function", "pick", "--keep"])
        .arg(&keep)
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        fs::read_to_string(keep.join("src/lib.rs")).unwrap(),
        format!("#[hax_lib::ensures(|verificable_result| true)]\n{PURE}\n")
    );
    assert!(!keep.join("replay.log").exists());
}

// Exhaustive matches and struct patterns used by 0.1.0 consumers must compile.
#[test]
fn original_report_and_controls_remain_source_compatible() {
    use verificable::{Report, Theorem};
    let Verifier {
        timeout: _,
        keep: _,
        verbose: _,
        reuse_dependencies: _,
    } = Verifier::default();
    let Report {
        mode,
        theorems,
        rungs: _,
    } = Report {
        mode: Mode::PanicFreedom,
        theorems: vec![],
        rungs: vec![],
    };
    match mode {
        Mode::Contracts | Mode::PanicFreedom => {}
    }
    for Theorem {
        name: _,
        conditions: _,
        axioms: _,
    } in theorems
    {}
}

#[test]
fn unsupported_contract_aliases_cannot_disappear_from_a_scan() {
    for hidden in [
        "#[r#cfg_attr(all(), hax_lib::ensures(|r| false))] fn guard(x:u8)->u8{x}",
        "#[r#cfg_attr(all(), cfg_attr(all(), hax_lib::requires(false)))] fn g(x:u8)->u8{x}",
        "#[cfg_attr(all(), r#cfg_attr(all(), r#hax_lib::r#ensures(|r| false)))] fn g(x:u8)->u8{x}",
        "use hax_lib::ensures as post; #[r#cfg_attr(all(), r#cfg_attr(all(), post(|r| false)))] fn g(x:u8)->u8{x}",
        "struct A{n:u8} impl A{ #[r#cfg_attr(all(), hax_lib::ensures(|r| false))] fn read(&self)->u8{self.n} }",
        "use hax_lib::ensures as post; #[post(|r| r == y)] fn g(y:u8)->u8{y}",
        "use hax_lib::{requires as need, ensures as post}; #[need(y > 1)] fn g(y:u8)->u8{y}",
        "use crate::{nested::{ensures as post}}; #[cfg_attr(test, post(|r| true))] fn g(){}",
        "use post as final_post; use hax_lib::ensures as post; #[final_post(|_| true)] fn g(){}",
        "mod m { use hax_lib::ensures as post; #[post(|_| true)] fn g(){} }",
        "use hax_lib::ensures as post; struct A{n:u8} impl A{ #[post(|r| true)] fn g(&self)->u8{self.n} }",
        "use hax_lib::{attributes as spec}; #[spec] impl Missing { fn g(&self){} }",
    ] {
        let source = format!("{hidden} {PURE}");
        for name in [None, Some("pick")] {
            let s = scan(&source, name).unwrap();
            assert!(!s.blockers.is_empty(), "{source} {s:?}");
            assert!(s.excluded.iter().any(|e| e.explicit_contract), "{source}");
            assert!(plan(&source, name).is_err());
        }
    }
    let text = format!("#!/usr/bin/env rust-script\n{PURE}");
    let s = scan(&text, None).unwrap();
    assert_eq!(s.targets[0].line, 2);
    assert_eq!(&text[s.targets[0].start..s.targets[0].end], PURE);
}

#[test]
fn inherent_methods_keep_qualified_names_and_explicit_state() {
    let source = include_str!("../cases/account.rs");
    let inventory = scan(source, None).unwrap();
    assert!(inventory.blockers.is_empty());
    assert_eq!(inventory.scope, Scope::File);
    assert!(inventory.excluded.is_empty());
    let names: Vec<_> = inventory.targets.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        ["Account::balance", "Account::set", "Account::increment"]
    );
    assert!(inventory.targets.iter().all(|t| t.mode == Mode::Contracts));
    assert_eq!(
        inventory.targets[0].method.as_deref(),
        Some("Account.impl.balance")
    );
    assert!(inventory.targets[2].requires);
    assert!(plan(source, Some("set")).is_err());
    assert!(verificable::verification_mode(source).is_err());
    let mut two = include_str!("../cases/reading.rs").to_owned();
    two.push_str("struct Meter {current:u32} impl Meter { fn get(&self)->u32 { self.current } }");
    let names = plan(&two, None).unwrap();
    assert_eq!(
        names,
        [
            ("Reading::get".into(), Mode::PanicFreedom),
            ("Meter::get".into(), Mode::PanicFreedom)
        ]
    );
    assert!(plan(&two, Some("Other::get")).is_err());
    assert!(plan(&two, Some("get")).is_err());
    assert_eq!(plan(&two, Some("Meter::get")).unwrap(), [names[1].clone()]);
    let renamed = two.replace("Reading", "Sensor");
    let dropped = verificable::verify_pinned(
        &renamed,
        Some("Reading::get"),
        &[("Reading::get", Mode::PanicFreedom)],
    );
    assert!(matches!(dropped, Err(Error::Input(_))));
}

#[test]
fn complete_receiver_includes_its_unique_dependency_graph() {
    let src = r#"
#[derive(Debug, Clone, Copy)] enum Choice { Small, Large(u32) }
#[derive(Debug)] struct Entry { threshold:u32, choice:Choice }
impl Entry {
    const fn threshold(&self)->u32{ self.threshold }
    fn current(&self)->u32{ self.threshold }
}
"#;
    let s = scan(src, None).unwrap();
    assert!(s.blockers.is_empty());
    assert_eq!(s.scope, Scope::File);
    assert!(s.excludes_debug);
    assert_eq!(s.targets[0].types, ["Choice", "Entry"]);
    assert_eq!(s.targets[0].method.as_deref(), Some("Entry.impl.threshold"));
    assert!(
        !scan(include_str!("../cases/account.rs"), None)
            .unwrap()
            .excludes_debug
    );
    let temp = verificable::Workspace::create(None).unwrap();
    let path = temp.dir().join("input.rs");
    fs::write(&path, src).unwrap();
    let keep = temp.dir().join("kept");
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .env("PATH", "")
        .arg("--keep")
        .arg(&keep)
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let projection = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
    for text in [
        "enum Choice",
        "struct Entry",
        "const fn threshold",
        "fn current",
    ] {
        assert_eq!(projection.matches(text).count(), 1, "{projection}");
    }
    assert_eq!(projection.matches("verificable_self: Entry").count(), 2);
}

#[test]
fn extracting_an_item_cannot_change_a_path_pattern_into_a_binding() {
    for item in [
        "fn same(k: u8) -> u8 { k }",
        "fn local(x: u8) -> u8 { let k = x; k }",
        "#[hax_lib::ensures(|k| k == x)] fn post(x: u8) -> u8 { x }",
        "struct A { v:u8 } impl A { fn write(&mut self,k:u8) { self.v=k; } }",
        "struct A { v:u8 } impl A { fn read(&self)->u8 { let k=self.v; k } }",
    ] {
        for prefix in [
            "const k:u8=0;",
            "use dependency::VALUE as k;",
            "static k:u8=0;",
        ] {
            let src = format!("{prefix} {item}");
            let inv = scan(&src, None).unwrap();
            assert!(inv.targets.is_empty(), "{src}");
            assert!(
                inv.excluded
                    .iter()
                    .any(|e| e.reason.contains("ambiguous binding k")),
                "{src}: {inv:?}"
            );
            assert!(plan(&src, None).is_err());
        }
    }
}

#[test]
fn boolean_postconditions_are_reported_on_the_original_function_only() {
    let src = "use other::Item;\n#[hax_lib::ensures(|r| (r < 10) == v)] fn f(v: bool) -> u8 { if v { 1 } else { 20 } }\n#[hax_lib::ensures(|r| r == x)] fn same(x:u8) -> u8 { x }";
    let scan = scan(src, None).unwrap();
    assert!(scan.blockers.is_empty());
    assert!(scan.targets[0].normalized_postcondition);
    assert!(!scan.targets[1].normalized_postcondition);
    let temp = verificable::Workspace::create(None).unwrap();
    let path = temp.dir().join("original.rs");
    fs::write(&path, src).unwrap();
    let keep = temp.dir().join("workspace");
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .env("PATH", "")
        .args(["--function", "f", "--keep"])
        .arg(&keep)
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stderr).contains("f normalized_postcondition=true"));
    let selected = &scan.targets[0];
    assert_eq!(src.lines().nth(1), Some(&src[selected.start..selected.end]));
    assert_eq!(fs::read_to_string(path).unwrap(), src);
    let projected = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
    assert!(projected.contains("(if (r < 10) { v } else if v { false } else { true })"));
    assert!(projected.ends_with("fn f(v: bool) -> u8 { if v { 1 } else { 20 } }\n"));
    assert!(!projected.contains("fn same"));
    assert!(include_str!("../cases/packet.rs").contains("accepted == (length"));
    let previous = verificable::scan(include_str!("../cases/packet.rs"), None).unwrap();
    assert!(previous.targets.iter().all(|t| !t.normalized_postcondition));
}

#[test]
fn reject_impossible_preconditions_before_strict_selected_and_pinned_runs() {
    use verificable::Precondition;
    let root = tempfile::tempdir().unwrap();
    let keep = root.path().join("never");
    let controls = Verifier {
        keep: Some(keep.clone()),
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    for assumption in ["false", "x > 255", "x == 0 && x != 0"] {
        let source = format!("#[hax_lib::requires({assumption})] {POST} {PURE}");
        let inventory = scan(&source, None).unwrap();
        assert!(matches!(
            inventory.targets[0].precondition,
            Precondition::Impossible(_)
        ));
        assert_eq!(
            inventory.json()["targets"][0]["precondition"]["status"],
            "impossible"
        );
        assert!(plan(&source, None).is_err());
        assert!(verificable::verification_mode(&source).is_err());
        assert!(matches!(controls.verify(&source), Err(Error::Input(_))));
        assert!(matches!(
            controls.verify_contracts(&source),
            Err(Error::Input(_))
        ));
        assert!(matches!(
            controls.verify_selected(&source, Some("pick")),
            Err(Error::Input(_))
        ));
        assert!(matches!(
            controls.verify_pinned(&source, None, &[("pick", Mode::Contracts)]),
            Err(Error::Input(_))
        ));
        assert!(!keep.exists());
    }
    let account = include_str!("../cases/account.rs");
    let invalid = account.replace("self.balance < 100", "self.balance > 0xffff_ffff");
    let name = Some("Account::increment");
    let inventory = scan(&invalid, name).unwrap();
    assert!(matches!(
        inventory.targets[0].precondition,
        Precondition::Impossible(_)
    ));
    assert!(matches!(
        controls.verify_selected(&invalid, name),
        Err(Error::Input(_))
    ));
    assert!(!keep.exists());
    let inventory = scan(account, name).unwrap();
    assert_eq!(
        inventory.targets[0].precondition,
        Precondition::Witness(vec![
            ("verificable_field0".into(), "0".into()),
            ("verificable_field1".into(), "0".into()),
        ])
    );
}

#[test]
fn bounded_precondition_diagnostics_do_not_claim_an_existence_proof() {
    use verificable::Precondition;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pre.rs");
    for (condition, code, status) in [
        ("x > 255", 2, "impossible"),
        ("x > 254", 0, "witness"),
        ("x * x == 3", 2, "panics"),
        ("x < 256", 2, "unknown"),
    ] {
        let src = format!("#[hax_lib::requires({condition})] {POST} {PURE}");
        fs::write(&file, &src).unwrap();
        let cli = || {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
            cmd.env("PATH", "");
            cmd
        };
        let out = cli().args(["scan", "--json"]).arg(&file).output().unwrap();
        assert_eq!(out.status.code(), Some(code));
        let inv = scan(&src, None).unwrap();
        let mut expected = inv.json();
        if status == "panics" {
            assert_eq!(&src[20..25], "x * x");
            expected["targets"][0]["precondition"]["panic"] = serde_json::json!({
                "operation":"mul", "kind":"overflow", "range":{"start":20, "end":25}
            });
        }
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
            expected
        );
        assert_eq!(inv.json()["targets"][0]["precondition"]["status"], status);
        if status == "witness" {
            assert_eq!(
                inv.targets[0].precondition,
                Precondition::Witness(vec![("x".into(), "255".into())])
            );
        }
        for args in [vec![], vec!["--strict"], vec!["--function", "pick"]] {
            let out = cli().args(args).arg(&file).output().unwrap();
            assert_eq!(out.status.code(), Some(if code == 2 { 2 } else { 3 }));
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert!(
                stderr.contains(&format!("precondition={status}")),
                "{stderr}"
            );
            if status == "unknown" {
                assert!(stderr.contains("satisfiability not established"));
            }
            assert!(out.stdout.is_empty());
        }
    }
}

#[test]
fn whole_receiver_getters_check_scalar_constraints_even_with_enum_fields() {
    use verificable::Precondition;
    let source = |assumption: &str| {
        format!(
            r#"
        enum Choice {{ Small, Large(u32) }}
        struct Entry {{ floor:u8, choice:Choice, enabled:bool }}
        #[hax_lib::attributes]
        impl Entry {{
            #[hax_lib::requires({assumption})]
            #[hax_lib::ensures(|r| r == self.floor)]
            fn get(&self) -> u8 {{ self.floor }}
        }}"#
        )
    };
    let verifier = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    for filter in [None, Some("Entry::get")] {
        for assumption in [
            "false",
            "!true",
            "1u8 > 1u8",
            "self.floor > 255",
            "self.enabled && !self.enabled",
            "self.floor < 10 && self.floor >= 10",
        ] {
            let original = source(assumption);
            let s = scan(&original, filter).unwrap();
            assert_eq!(s.targets.len(), 1, "{s:?}");
            assert_eq!(s.targets[0].types, ["Choice", "Entry"]);
            assert!(
                matches!(s.targets[0].precondition, Precondition::Impossible(_)),
                "{s:?}"
            );
            assert!(!s.blockers.is_empty());
            assert!(matches!(
                verifier.verify_selected(&original, filter),
                Err(Error::Input(_))
            ));
        }
        let valid = source("self.enabled && self.floor >= 255");
        let s = scan(&valid, filter).unwrap();
        assert!(s.blockers.is_empty(), "{s:?}");
        assert_eq!(
            s.targets[0].precondition,
            Precondition::Witness(vec![
                ("verificable_self.floor".into(), "255".into()),
                ("verificable_self.enabled".into(), "true".into()),
            ])
        );
        let hard = scan(&source("self.floor * self.floor == 3"), filter).unwrap();
        assert!(matches!(
            hard.targets[0].precondition,
            Precondition::Panics {
                satisfiable: Some(false),
                ..
            }
        ));
        assert!(
            hard.blockers
                .iter()
                .any(|reason| reason.contains("precondition=panics"))
        );
        assert!(matches!(
            verifier.verify_selected(&source("self.floor * self.floor == 3"), filter),
            Err(Error::Input(_))
        ));
    }
}

#[test]
fn blocked_primitive_bindings_cannot_emit_scalar_witnesses() {
    let src = "type u16 = u8; #[hax_lib::requires(x > 255)] #[hax_lib::ensures(|r| r == x)] fn pick(x:u16)->u16{x}";
    for filter in [None, Some("pick")] {
        let s = scan(src, filter).unwrap();
        assert!(s.blockers.iter().any(|b| b.contains("shadows u16")));
        assert_eq!(s.json()["targets"][0]["precondition"]["status"], "unknown");
        assert!(
            s.json()["targets"][0]["precondition"]
                .get("inputs")
                .is_none()
        );
        assert!(plan(src, filter).is_err());
    }
}

#[test]
fn literal_false_is_impossible_beyond_the_scalar_search_limit() {
    let fields = (0..33)
        .map(|i| format!("x{i}: u8"))
        .collect::<Vec<_>>()
        .join(", ");
    for (condition, status) in [
        ("false", "impossible"),
        ("(((false)))", "impossible"),
        ("x0 > 255", "unknown"),
    ] {
        let free = format!(
            "#[hax_lib::requires({condition})] #[hax_lib::ensures(|r|r == x0)] fn pick({fields})->u8 {{ x0 }}"
        );
        let getter = format!(
            r#"
            enum Kind {{ A, B }}
            struct Entry {{ kind: Kind, {fields} }}
            #[hax_lib::attributes]
            impl Entry {{
                #[hax_lib::requires({})]
                #[hax_lib::ensures(|r| r == self.x0)]
                fn get(&self) -> u8 {{ self.x0 }}
            }}
        "#,
            condition.replace("x0", "self.x0")
        );
        assert!(matches!(
            verificable::verification_mode(&free),
            Err(Error::Input(_))
        ));
        for (src, name) in [(&free, "pick"), (&getter, "Entry::get")] {
            for filter in [None, Some(name)] {
                let s = scan(src, filter).unwrap();
                assert_eq!(s.targets.len(), 1, "{s:?}");
                assert_eq!(s.json()["targets"][0]["precondition"]["status"], status);
                assert!(
                    s.blockers
                        .iter()
                        .any(|reason| reason.contains(&format!("precondition={status}")))
                );
                assert!(matches!(plan(src, filter), Err(Error::Input(_))));
                assert!(matches!(
                    verificable::verify_selected(src, filter),
                    Err(Error::Input(_))
                ));
            }
        }
    }
}
