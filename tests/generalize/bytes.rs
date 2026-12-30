//! The fixture uses two nibbles per byte and deliberately rejects empty strings.
use super::*;

const CODEC: &str = r#"fn pack(bytes: &[u8]) -> String {
    let mut text = String::new();
    for &byte in bytes {
        text.push(char::from(byte >> 4));
        text.push(char::from(byte & 15));
    }
    text
}

fn unpack(text: &str) -> Result<Vec<u8>, ()> {
    if text.is_empty() { return Err(()); }
    let mut bytes = Vec::new();
    for pair in text.as_bytes().chunks(2) {
        bytes.push((pair[0] << 4) | pair[1]);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{pack as write, unpack as read};
    #[test]
    fn preserves_bytes() {
        for value in [&b"x"[..], b"yz", &[1_u8, 200, 3][..]] {
            assert_eq!(read(&write(value)), Ok(value.to_vec()));
        }
    }
}
"#;

fn broken() -> String {
    CODEC.replace(
        "bytes.push(",
        "if pair[0] == 9 && bytes.len() == 1 { return Err(()); } bytes.push(",
    )
}

#[test]
fn round_trip_varies_each_position_and_keeps_the_regression() {
    let dir = package();
    let root = dir.path();
    put(root, "src/lib.rs", CODEC);
    let preview = generalize(root, &[], 0);
    assert!(
        preview.contains("action=convert") && preview.contains("6 byte positions"),
        "{preview}"
    );
    assert_eq!(read(root, "src/lib.rs"), CODEC);
    let write = generalize(root, &["--all-tests", "--write"], 0);
    assert!(
        write.contains(
            "--exact tests::preserves_bytes tests::verificable_generalized_preserves_bytes"
        ),
        "{write}"
    );
    let written = read(root, "src/lib.rs");
    assert!(written.contains("u8::MIN..=u8::MAX"));
    assert!(cargo(root, &["--lib"], 0).contains("2 passed"));
    generalize(root, &["--all-tests", "--write"], 0);
    assert_eq!(read(root, "src/lib.rs"), written);
    let folded = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(folded.contains("action=merge"));
    let merged = read(root, "src/lib.rs");
    assert!(merged.contains(r#"&b"x"[..], b"yz", &[1_u8, 200, 3][..]"#));
    assert!(cargo(root, &["--lib"], 0).contains("1 passed"));
    generalize(root, &["--all-tests", "--replace"], 0);
    assert_eq!(read(root, "src/lib.rs"), merged);
}

#[test]
fn an_unseen_second_byte_can_disprove_the_rule_without_installing_it() {
    let dir = package();
    let root = dir.path();
    let bad = broken();
    put(root, "src/lib.rs", &bad);
    assert!(cargo(root, &["--lib"], 0).contains("1 passed"));
    for option in ["--write", "--replace"] {
        let log = generalize(root, &["--all-tests", option], 3);
        assert!(
            log.contains("seed=0 input=(144,)") && log.contains("[121, 144]"),
            "{log}"
        );
        assert_eq!(read(root, "src/lib.rs"), bad);
    }
}

#[test]
fn only_literal_byte_tables_and_the_same_input_can_supply_this_rule() {
    let dir = package();
    let root = dir.path();
    for modified in [
        CODEC.replace("value.to_vec()", "b\"x\".to_vec()"),
        CODEC.replace("write(value)", "write(b\"x\")"),
        CODEC.replace("b\"yz\"", "another_case()"),
        CODEC.replace("b\"yz\"", &format!("b\"{}\"", "x".repeat(257))),
        CODEC.replace("Ok(value.to_vec())", "Some(value.to_vec())"),
        CODEC.replace("assert_eq!", "assert_ne!"),
        CODEC.replace("for value", "let _ = prepare(); for value"),
        CODEC.replace("let mut text", "notify(); let mut text"),
        CODEC.replace(
            "let mut text",
            "let _ = std::fs::read(\"local\"); let mut text",
        ),
        CODEC.replace("let mut text", "let _ = request!(); let mut text"),
        CODEC.replace("fn pack", "#[cfg(feature = \"other\")] fn pack"),
        CODEC.replace("fn unpack", "#[hax_lib::requires(false)] fn unpack"),
        CODEC.replace("use super::", "use custom::Ok; use super::"),
        CODEC.replace("use super::", "use custom::assert_eq; use super::"),
        CODEC.replace("use super::", "use custom::*; use super::"),
        CODEC.replace("fn pack", "type String = external::Text; fn pack"),
    ] {
        put(root, "src/lib.rs", &modified);
        let output = generalize(root, &["--all-tests", "--write"], 0);
        assert!(!output.contains("action=convert"), "{modified}\n{output}");
        assert_eq!(read(root, "src/lib.rs"), modified);
    }
}

#[test]
fn reverse_order_option_and_plain_returns_preserve_the_same_rule() {
    let dir = package();
    let root = dir.path();
    let option = CODEC
        .replace("Result<Vec<u8>, ()>", "Option<Vec<u8>>")
        .replace("return Err(())", "return None")
        .replace("Ok(bytes)", "Some(bytes)")
        .replace("read(&write(value)), Ok(value.to_vec())", "Some(value.to_vec()), read(&write(value))")
        .replace("bytes.push((pair[0] << 4) | pair[1]);", r#"
        let Some(digit) = digit(pair[0]) else { return None; };
        bytes.push((digit << 4) | pair[1]);"#)
        .replace("fn unpack", "const fn digit(x: u8) -> Option<u8> { match x { 0..=15 => Some(x), _ => None } }\nfn unpack");
    let plain = CODEC
        .replace("Result<Vec<u8>, ()>", "Vec<u8>")
        .replace("return Err(())", "return Vec::new()")
        .replace("Ok(bytes)", "bytes")
        .replace("Ok(value.to_vec())", "value.to_vec()");
    for source in [&option, &plain] {
        put(root, "src/lib.rs", source);
        let log = generalize(root, &["--all-tests", "--write"], 0);
        assert!(log.contains("action=convert"), "{log}");
        assert!(cargo(root, &["--lib"], 0).contains("2 passed"));
    }
    for source in [
        option.replace("Some(x)", "Some(other(x))"),
        option.replace("Some(x)", "digit(x)"),
        option.replace("const fn digit", "#[cfg(test)] const fn digit"),
        option.replace("use super::", "use foreign::Some; use super::"),
        plain.replace("use super::", "mod u8 {} use super::"),
        plain.replace("use super::", "use foreign::*; use super::"),
    ] {
        put(root, "src/lib.rs", &source);
        let log = generalize(root, &[], 0);
        assert!(!log.contains("action=convert"), "{log}");
    }
}

#[test]
fn an_integration_test_can_use_a_codec_from_its_own_library() {
    let dir = package();
    let root = dir.path();
    let (library, tests) = CODEC.split_once("#[cfg(test)]").unwrap();
    let library = library
        .replace("fn pack", "pub fn pack")
        .replace("fn unpack", "pub fn unpack");
    let test = tests.replace("use super::", "use shop::");
    put(root, "src/lib.rs", &library);
    put(root, "tests/adapter.rs", &test);
    let report = generalize(root, &["--test", "adapter"], 0);
    assert!(report.contains("action=convert"), "{report}");
    generalize(root, &["--all-tests", "--write"], 0);
    assert!(cargo(root, &["--test", "adapter"], 0).contains("2 passed"));
    assert_eq!(read(root, "src/lib.rs"), library);
    put(root, "tests/adapter.rs", &test);
    for prefix in [
        "type String = foreign::Other;",
        "use custom::Result;",
        "use custom::ExternalMethods;",
        "#[cfg(test)]",
    ] {
        put(root, "src/lib.rs", &format!("{prefix}\n{library}"));
        let output = generalize(root, &["--test", "adapter"], 0);
        assert!(!output.contains("action=convert"), "{output}");
    }
}
