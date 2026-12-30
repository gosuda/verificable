use super::*;

mod execution;

fn sites(source: &str) -> Vec<Site> {
    discover("src/lib.rs", source).unwrap()
}

#[test]
fn resolves_imports_per_module_and_keeps_source_order() {
    let input = r#"
        use std::io::{self, Error, Result as IoResult};
        pub fn ordinary() -> bool { true }
        pub struct QueryResult;
        pub fn ordinary_record() -> QueryResult { QueryResult }
        pub fn send<T>(x: T) -> io::Result<T> { Ok(x) }
        pub fn recv() -> IoResult<()> { Ok(()) }
        pub fn stop() -> Result<(), Error> { Ok(()) }
        mod nested {
            use std::io::Result;
            pub struct Cache<'a>(pub &'a str);
            impl<'a> Cache<'a> {
                pub fn read(&self) -> Result<&'a str> { Ok(self.0) }
            }
        }
        pub async fn r#try() -> Result<usize, &'static str> { Ok(42) }
        pub fn flush() -> ::core::result::Result<(), std::string::String> { Ok(()) }
        pub fn write_all(_: &[u8]) -> std::io::Result<usize> { Ok(0) }
    "#;
    let found = sites(input);
    assert_eq!(
        found
            .iter()
            .map(|s| s.function.as_str())
            .collect::<Vec<_>>(),
        [
            "send",
            "recv",
            "stop",
            "nested::Cache::read",
            "try",
            "flush",
            "write_all"
        ]
    );
    for site in &found {
        assert_eq!(site.reason, None, "{site:?}");
        assert!(!site.write);
        assert_eq!(site.id.len(), 64);
        assert!(site.id.bytes().all(|c| c.is_ascii_hexdigit()));
        let value = serde_json::to_value(site).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 7);
        assert_eq!(value["file"], "src/lib.rs");
    }
}

#[test]
fn only_unambiguous_byte_writes_can_receive_a_prefix() {
    for input in [
        "pub fn write(b: &[u8]) -> std::io::Result<usize> { Ok(b.len()) }",
        "impl W { pub async fn write(&mut self, b: &[u8]) -> Result<usize, std::io::Error> { Ok(b.len()) } }",
        "use std::io::{self, Write}; impl Write for W { fn write(&mut self, b: &[u8]) -> io::Result<usize> { Ok(b.len()) } }",
        "impl ::std::io::Write for W { fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { Ok(b.len()) } }",
    ] {
        let found = sites(input);
        assert_eq!(found.len(), 1, "{input}");
        assert_eq!(found[0].reason, None, "{input}");
        assert!(found[0].write);
    }
}

#[test]
fn explains_holds_and_refuses_to_edit_them() {
    for input in [
        "pub fn save() -> Result<(), MyError> { Ok(()) }",
        "pub fn save() -> Result<(), &str> { Ok(()) }",
        "pub fn save() -> anyhow::Result<()> { Ok(()) }",
        "type Result<T> = std::io::Result<T>; pub fn save() -> Result<()> { Ok(()) }",
        "type Reply = std::io::Result<()>; pub fn save() -> Reply { Ok(()) }",
        "#[cfg(test)] use std::io::Result as Reply; pub fn save() -> Reply<()> { Ok(()) }",
        "use custom::Result; pub fn save() -> Result<(), String> { Ok(()) }",
        "use other::*; pub fn save() -> Result<(), String> { Ok(()) }",
        "use other::io; pub fn save() -> io::Result<()> { Ok(()) }",
        "mod std {} pub fn save() -> std::io::Result<()> { Ok(()) }",
        "mod std {} use std::io::Result; pub fn save() -> Result<()> { Ok(()) }",
        "struct String; pub fn save() -> Result<(), String> { Ok(()) }",
        "pub fn save<String>() -> Result<(), String> { Ok(()) }",
        "pub fn save() -> Result<(), String> { unsafe { use_raw() } }",
        "pub unsafe fn save() -> std::io::Result<()> { Ok(()) }",
        "pub const fn save() -> Result<(), &'static str> { Ok(()) }",
        "pub fn save() -> std::io::Result<()> { save_impl!() }",
        "#[hax_lib::requires(true)] pub fn save() -> std::io::Result<()> { Ok(()) }",
        "#[async_trait] impl Store { pub async fn save() -> std::io::Result<()> { Ok(()) } }",
        "#[cfg(test)] mod t { pub fn save() -> std::io::Result<()> { Ok(()) } }",
        "#[tokio::test] async fn save() -> std::io::Result<()> { Ok(()) }",
        "pub fn write() {}",
        "pub fn write(_: &[u8]) -> std::io::Result<usize> { Ok(0) }",
        "pub fn write(b: &[u8]) -> std::io::Result<()> { Ok(()) }",
        "pub fn write(b: &[u16]) -> std::io::Result<usize> { Ok(b.len()) }",
        "pub fn write(b: &[u8], c: &[u8]) -> std::io::Result<usize> { Ok(b.len()) }",
        "pub fn write(data: &[u8]) -> std::io::Result<usize> { let data = &[1, 2]; Ok(data.len()) }",
        "type u8 = u16; pub fn write(b: &[u8]) -> std::io::Result<usize> { Ok(b.len()) }",
        "trait Write {} impl Write for W { fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { Ok(b.len()) } }",
        "trait Reader { fn read(&self) -> std::io::Result<u8> { Ok(0) } }",
        "pub fn read() -> std::io::Result<u8> { #![allow(unused)] Ok(0) }",
    ] {
        let found = sites(input);
        assert_eq!(found.len(), 1, "{input}");
        assert!(found[0].reason.is_some(), "{input}");
        assert!(!found[0].write);
        assert!(found[0].instrument(input, "").is_err(), "{input}");
    }
}

#[test]
fn identity_and_edit_use_original_bytes_including_the_preamble() {
    let header = "\u{feff}#!/usr/bin/env rust-script\r\n// 한글 🦀\r\n\
        pub fn load<'a>(s: &'a str) -> Result<&'a str, String> {";
    let body = "\r\n    // }\r\n    let __verificable_fault = s; Ok(__verificable_fault)\r\n";
    let rest = "}\r\nmod other { pub fn load() -> std::io::Result<()> { Ok(()) } }\r\n";
    let input = format!("{header}{body}{rest}");
    let found = sites(&input);
    assert_eq!(found.len(), 2);
    let site = &found[0];
    assert_eq!((site.line, site.end_line), (3, 6));
    assert_eq!(site.id, sites(&input)[0].id);
    assert_ne!(site.id, found[1].id);
    assert_ne!(site.id, discover("lib.rs", &input).unwrap()[0].id);
    let changed = format!("{input} ");
    assert_ne!(site.id, sites(&changed)[0].id);
    assert!(site.instrument(&changed, "").is_err());
    let runtime = "/* runtime */\n pub fn extra() {} // end";
    let edited = site.instrument(&input, runtime).unwrap();
    assert!(edited.starts_with(header));
    assert!(edited.ends_with(rest));
    for part in [body, runtime, &site.id] {
        assert_eq!(edited.matches(part).count(), 1);
    }
    syn::parse_file(&edited).unwrap();
}

#[test]
fn rejects_duplicate_definitions_test_scopes_and_broken_input() {
    let item = "pub fn run() -> std::io::Result<()> { Ok(()) }";
    let input = item.repeat(2);
    let found = sites(&input);
    assert_eq!(found.len(), 2);
    assert_ne!(found[0].id, found[1].id);
    for mut site in found {
        assert!(site.reason.is_some());
        site.reason = None;
        assert!(site.instrument(&input, "").is_err());
    }
    assert!(discover("tests/run.rs", item).unwrap()[0].reason.is_some());
    assert!(discover("src/lib.rs", "pub fn run(").is_err());
}
