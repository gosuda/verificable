use std::time::Duration;
use verificable::{Error, Verifier, verify};

#[test]
fn unsupported_or_incomplete_input_is_rejected_before_launch() {
    for text in [
        "",
        "// no functions",
        "#[hax_lib::requires(x > 0)] fn unchecked(x: u8) -> u8 { x }",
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
    let temp = verificable::Workspace::create(None).unwrap();
    std::fs::write(temp.dir().join("prove.log"), "previous run").unwrap();
    let settings = Verifier {
        keep: Some(temp.dir().to_owned()),
        ..Verifier::default()
    };
    let result = settings.verify(include_str!("../cases/packet.rs"));
    assert!(matches!(result, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists));
    assert_eq!(
        std::fs::read_to_string(temp.dir().join("prove.log")).unwrap(),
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

#[test]
fn distinguishes_plain_files_from_explicit_contracts_before_launch() {
    use verificable::{Mode, verification_mode, verify_contracts};
    let plain = include_str!("../cases/plain.rs");
    let contracts = include_str!("../cases/packet.rs");
    assert_eq!(verification_mode(plain).unwrap(), Mode::PanicFreedom);
    assert_eq!(verification_mode(contracts).unwrap(), Mode::Contracts);
    assert!(matches!(verify_contracts(plain), Err(Error::Input(_))));
    let settings = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    assert!(matches!(settings.verify(plain), Err(Error::Timeout("hax"))));
    assert!(matches!(
        settings.verify_contracts(contracts),
        Err(Error::Timeout("hax"))
    ));
    for invalid in [
        format!("{plain}\n{contracts}"),
        format!("{contracts}\n{plain}"),
        "#[cfg(test)] mod tests {}".to_owned(),
        format!("{plain}\nmod production {{}}"),
        format!("{plain}\n#[cfg(any())] mod tests {{}}"),
        format!("{plain}\n#[cfg(test)] mod tests;"),
        format!("{plain}\n#[cfg(test)] pub mod tests {{}}"),
        format!("{plain}\n#[cfg(test)] mod more {{}}"),
        "fn f(x: u8) -> u8 { assert!(x < 255); x + 1 }".to_owned(),
    ] {
        assert!(
            matches!(verification_mode(&invalid), Err(Error::Input(_))),
            "{invalid}"
        );
    }
}
