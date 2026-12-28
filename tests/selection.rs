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
fn machine_scan_needs_no_toolchain_and_never_claims_a_proof() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("subject.rs");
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
        vec!["--json"],
        vec!["scan", "--keep", "dir"],
    ] {
        let output = cli().args(&args).arg(&file).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    let keep = dir.path().join("only-pick");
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
