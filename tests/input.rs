use std::time::Duration;
use verificable::{Error, Verifier, verify};

#[test]
fn unsupported_or_incomplete_input_is_rejected_before_launch() {
    for text in [
        "",
        "// no functions",
        "fn unchecked(x: u8) -> u8 { x }",
        "#[hax_lib::ensures(|r| r == x)] unsafe fn f(x: u8) -> u8 { x }",
        "#[cfg(any())] #[hax_lib::ensures(|r| r == x)] fn f(x: u8) -> u8 { x }",
        "#[hax_lib::ensures(|r| true)] fn f(x: u8) -> u8 { panic!() }",
        "#[hax_lib::ensures(|r| true)] fn f(x: u8) -> u8 { other(x) }",
    ] {
        assert!(matches!(verify(text), Err(Error::Input(_))), "{text}");
    }
}

#[test]
fn deadline_is_enforced_before_first_tool() {
    let settings = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    assert!(matches!(
        settings.verify(include_str!("../cases/packet.rs")),
        Err(Error::Timeout("hax"))
    ));
}

#[test]
fn input_rejection_does_not_create_a_workspace() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rejected");
    let settings = Verifier {
        keep: Some(path.clone()),
        ..Verifier::default()
    };
    assert!(matches!(settings.verify(""), Err(Error::Input(_))));
    assert!(matches!(settings.verify("fn"), Err(Error::Syntax(_))));
    assert!(!path.exists());
}

#[test]
fn retained_workspaces_are_never_reused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("prove.log"), "previous run").unwrap();
    let settings = Verifier {
        keep: Some(dir.path().to_owned()),
        ..Verifier::default()
    };
    let result = settings.verify(include_str!("../cases/packet.rs"));
    assert!(matches!(result, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("prove.log")).unwrap(),
        "previous run"
    );
}

#[test]
fn one_contract_cannot_cover_another_function() {
    let source = format!(
        "{}\nfn extra(x: u8) -> u8 {{ x }}",
        include_str!("../cases/packet.rs")
    );
    assert!(matches!(verify(&source), Err(Error::Input(message)) if message.contains("extra")));
}
