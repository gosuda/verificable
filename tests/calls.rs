use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan};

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
    assert_eq!(exact, scan(src, None).unwrap().json());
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
        assert!(
            plan(&src, Some("fit"))
                .unwrap_err()
                .to_string()
                .contains("prove both")
        );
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
        "fn fit(x:u8)->u8 { limit(0) }",
        "fn fit(x:u8)->u8 { limit(x+1) }",
        "fn fit(x:u8)->u8 { limit(missing) }",
        "fn fit(x:u8)->u8 { limit(limit(x)) }",
        "fn fit(x:u8)->u8 { limit(x)+1 }",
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
        "fn limit(x:u8)->u8 { cap(x) } fn cap(x:u8)->u8 { x }",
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
        format!("#[hax_lib::requires(x < 255)] {POST}{HELPER} {POST}{CALLER}"),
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
