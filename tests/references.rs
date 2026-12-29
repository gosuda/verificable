use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan};

const CASE: &str = include_str!("../cases/references.rs");

#[test]
fn borrows_keep_their_input_and_output_contracts() {
    let selected = scan(CASE, None).unwrap();
    assert_eq!(selected.scope, Scope::File);
    assert_eq!(
        plan(CASE, None).unwrap(),
        [
            ("read".into(), Mode::Contracts),
            ("replace".into(), Mode::Contracts)
        ]
    );
    for target in &selected.targets {
        assert!(!target.requires);
        assert!(target.method.is_none());
        assert!(!target.normalized_postcondition);
        let name = Some(target.name.as_str());
        let single = scan(CASE, name).unwrap();
        assert_eq!(single.scope, Scope::Function);
        assert_eq!(single.targets.len(), 1);
        assert!(single.blockers.is_empty());
    }
    let tmp = verificable::Workspace::create(None).unwrap();
    let path = tmp.dir().join("proof");
    let verifier = Verifier {
        keep: Some(path.clone()),
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    assert!(matches!(
        verifier.verify_selected(CASE, None),
        Err(Error::Timeout("hax"))
    ));
    assert_eq!(fs::read_to_string(path.join("src/lib.rs")).unwrap(), CASE);
}

#[test]
fn scalar_borrows_work_without_user_annotations() {
    for ty in ["u8", "u16", "u32", "u64", "bool"] {
        let src = format!(
            "fn read(x: &{ty}) -> {ty} {{ *x }}
            fn store(x: &mut {ty}, v: {ty}) -> {ty} {{ *x = v; *x }}"
        );
        assert_eq!(
            plan(&src, None).unwrap(),
            [
                ("read".into(), Mode::PanicFreedom),
                ("store".into(), Mode::PanicFreedom)
            ]
        );
    }
}

#[test]
fn reject_other_places_escapes_and_unchecked_borrow_assumptions() {
    for source in [
        "fn f(x: &mut u8, y: &u8) -> u8 { *x = *y; *x }",
        "fn f(y: u8, x: &mut u8) -> u8 { *x = y; y }",
        "fn f(x: &u8) -> &u8 { x }",
        "fn f(x: &&u8) -> u8 { **x }",
        "fn f(x: &'static u8) -> u8 { *x }",
        "fn f(x: *mut u8) -> u8 { *x }",
        "fn f(x: u8) -> u8 { *x }",
        "fn f(x: &u8) -> u8 { *x = 1; *x }",
        "fn f(x: &mut u8) -> u8 { let y = x; *y }",
        "fn f(x: &mut u8) -> u8 { let x = 1; x }",
        "fn f(x: &mut u8) -> u8 { *future(x) }",
        "fn f(x: &mut u8, y: u8) -> u8 { *y = 1; *x }",
        "fn f(x: &mut u8) -> u8 { *x += 1; *x }",
        "fn f(x: &mut u8) -> u8 { helper(x) }",
        "#[hax_lib::requires(*x > 0)] #[hax_lib::ensures(|r| r == *x)] fn f(x: &u8) -> u8 { *x }",
    ] {
        assert!(plan(source, None).is_err(), "{source}");
        assert!(verificable::verification_mode(source).is_err(), "{source}");
    }
}

#[test]
fn future_is_only_the_post_state_of_the_mutable_argument() {
    for src in [
        CASE.replace("r == *x", "r == *future(x)"),
        CASE.replace("old == *x", "{ *x = 1; old == *x }"),
        CASE.replace("*future(x)", "*future(next)"),
        CASE.replace("*future(x)", "*future(x, x)"),
        CASE.replace("*future(x)", "*other(x)"),
        CASE.replace("|old|", "|future|"),
        CASE.replace("|old|", "|x|"),
        CASE.replace("|old| old", "|next| next"),
        CASE.replace("next", "future"),
        format!("use other::future;\n{CASE}"),
        format!("fn future(x: u16) -> u16 {{ x }}\n{CASE}"),
        format!("use other::u16;\n{CASE}"),
    ] {
        assert!(plan(&src, None).is_err(), "{src}");
        assert!(plan(&src, Some("replace")).is_err(), "{src}");
    }
}

#[test]
fn keep_the_macro_generated_final_value_out_of_user_contracts() {
    for source in [
        CASE.replace("next", "x_future"),
        CASE.replace("|old| old", "|x_future| x_future"),
        CASE.replace("old == *x", "x_future == x_future"),
        CASE.replace(
            "*future(x) == next",
            "{ let x_future = next; *future(x) == x_future }",
        ),
        "fn store(slot: &mut u8, slot_future: u8) -> u8 { *slot = slot_future; *slot }".into(),
    ] {
        assert!(plan(&source, None).is_err(), "{source}");
        assert!(verificable::verification_mode(&source).is_err(), "{source}");
    }
    // Body locals have their own scope. Shared borrows have no final-value parameter.
    for source in [
        CASE.replace("let old = *x;", "let x_future = *x; let old = x_future;"),
        CASE.replace("next", "y_future"),
        "#[hax_lib::ensures(|x_future| x_future == *x)] fn read(x: &u8) -> u8 { *x }".into(),
        "fn add(x: &u8, x_future: u8) -> u8 { *x + x_future }".into(),
    ] {
        assert!(plan(&source, None).is_ok(), "{source}");
        assert!(verificable::verification_mode(&source).is_ok(), "{source}");
    }
}
