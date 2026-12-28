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
