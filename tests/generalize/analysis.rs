use super::*;

fn decision<'a>(report: &'a str, name: &str) -> &'a str {
    let prefix = format!("function={name} ");
    report
        .lines()
        .find(|line| line.contains(&prefix))
        .unwrap_or_else(|| panic!("missing {name} in {report}"))
}

#[test]
fn addresses_are_values_but_sockets_tasks_and_synchronization_need_a_model() {
    let dir = package();
    let root = dir.path();
    let source = r#"
#[test] fn address() {
    let a = std::net::SocketAddrV6::new(std::net::Ipv6Addr::LOCALHOST, 80, 0, 0);
    assert_eq!(a.port(), 80);
}
#[test] fn parse() { assert!("[::1]:80".parse::<std::net::SocketAddr>().is_ok()); }
#[test] fn ip() { assert!(std::net::Ipv4Addr::from([127,0,0,1]).is_loopback()); }
#[test] fn socket() { let _ = std::net::TcpStream::connect("127.0.0.1:1"); }
#[test] fn aliased() { use std::net::UdpSocket as S; let _ = S::bind("127.0.0.1:0"); }
#[test] fn dns() { assert!(addr.to_socket_addrs().is_ok()); }
#[test] fn thread() { std::thread::spawn(|| 1).join().unwrap(); }
#[test] fn sync() { std::sync::Barrier::new(1).wait(); }
#[test] fn lock() { let _guard = state.lock().unwrap(); }
#[test] fn shared() { let _ = AtomicBool::new(true); }
#[test] fn sends() { tx.send(1).unwrap(); }
#[test] fn channel() { let _ = std::sync::mpsc::channel::<u8>(); }
mod runtime { #[tokio::test] async fn task() { assert!(true); } }
"#;
    put(root, "tests/net.rs", source);
    let report = generalize(root, &["--all-tests", "--write"], 0);
    for name in ["address", "parse", "ip"] {
        let line = decision(&report, name);
        assert!(
            line.contains("action=suggest") && !line.contains("dst_test!"),
            "{line}"
        );
    }
    for name in [
        "socket",
        "aliased",
        "dns",
        "thread",
        "sync",
        "lock",
        "shared",
        "sends",
        "channel",
        "runtime::task",
    ] {
        let line = decision(&report, name);
        assert!(line.contains("dst_test!"), "{line}");
    }
    assert_eq!(read(root, "tests/net.rs"), source);
    assert!(!root.join("Cargo.lock").exists());
}

const FALLIBLE: &str = r#"use shop::refund;
#[test]
fn capped() -> Result<(), String> {
    let paid = 10u8;
    let actual = refund(paid, 12);
    assert_eq!(actual, 10);
    assert!(actual <= paid);
    Ok(())
}
"#;

#[test]
fn result_keeps_both_the_fixed_failure_and_the_generated_failure() {
    let dir = package();
    let root = dir.path();
    let file = "tests/result.rs";
    put(root, file, FALLIBLE);
    let report = generalize(root, &["--all-tests", "--write"], 0);
    assert!(
        decision(&report, "capped").contains("action=convert"),
        "{report}"
    );
    let written = read(root, file);
    assert!(written.starts_with(FALLIBLE.trim_end()));
    assert!(cargo(root, &["--test", "result"], 0).contains("2 passed"));

    let merge = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(decision(&merge, "verificable_generalized_capped").contains("action=merge"));
    let merged = read(root, file);
    assert!(merged.contains("fn capped() -> Result<(), String>"));
    assert!(merged.contains("Ok(())") && !merged.contains("fn verificable_generalized_capped"));
    let exact = ["--test", "result", "--", "--exact", "capped"];
    assert!(cargo(root, &exact, 0).contains("1 passed"));
    put(root, "src/lib.rs", "pub fn refund(_:u8, _:u8) -> u8 { 0 }");
    assert!(cargo(root, &exact, 101).contains("right: 10"));
    put(
        root,
        "src/lib.rs",
        "pub fn refund(n:u8, _:u8) -> u8 { if n == 0 { 1 } else { n } }",
    );
    assert!(cargo(root, &exact, 101).contains("seed=0 input=(0,)"));
}

#[test]
fn qualified_result_preserves_panics_on_new_inputs_without_installing_edits() {
    let dir = package();
    let root = dir.path();
    let file = "tests/round_trip.rs";
    let source = r#"#![deny(warnings)]
fn encode(n:u8) -> u8 { n }
fn decode(n:u8) -> u8 { 1 / n }
#[test] fn invert() -> ::std::result::Result<(), &'static str> {
    let n = 1u8;
    assert_eq!(decode(encode(n)), n, "identity?");
    ::core::result::Result::Ok(())
}
"#;
    put(root, file, source);
    assert!(cargo(root, &["--test", "round_trip"], 0).contains("1 passed"));
    for mode in ["--write", "--replace"] {
        let report = generalize(root, &["--all-tests", mode], 3);
        assert!(
            report.contains("divide by zero") && report.contains("seed=0 input=(0,)"),
            "{report}"
        );
        assert_eq!(read(root, file), source);
    }
    let repaired = source.replace("1 / n", "n");
    put(root, file, &repaired);
    generalize(root, &["--all-tests", "--replace"], 0);
    assert!(cargo(root, &["--test", "round_trip"], 0).contains("1 passed"));
}

#[test]
fn result_requires_an_unambiguous_success_path() {
    let dir = package();
    let root = dir.path();
    let source = r#"
#[test] fn propagated() -> Result<(), String> {
    helper()?; let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
}
#[test] fn early() -> Result<(), String> {
    if stop() { return Err("stopped".into()); }
    let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
}
#[test] fn failed() -> Result<(), String> {
    let x=2; assert_eq!(shop::refund(x,x),x); Err("failure".into())
}
#[test] fn alias() -> OtherResult<()> {
    let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
}
#[test] fn custom() -> other::Result<(), String> {
    let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
}
#[test] fn not_unit() -> Result<u8, String> {
    let x=2; assert_eq!(shop::refund(x,x),x); Ok(x)
}
mod hidden {
    type Result<T,E> = other::Result<T,E>;
    #[test] fn wrong_type() -> Result<(), String> {
        let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
    }
}
mod constructor {
    use other::finish as Ok;
    #[test] fn wrong_ok() -> Result<(), String> {
        let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
    }
}
mod prelude {
    use other::*;
    #[test] fn ambiguous() -> Result<(), String> {
        let x=2; assert_eq!(shop::refund(x,x),x); Ok(())
    }
}
#[test] #[should_panic] fn panics() { let x=2; assert_eq!(shop::refund(x,x),x); }
"#;
    put(root, "tests/result.rs", source);
    for mode in ["--write", "--replace"] {
        let report = generalize(root, &["--all-tests", mode], 0);
        assert_eq!(report.matches("action=hold").count(), 10, "{report}");
        assert!(decision(&report, "propagated").contains('?'));
        assert!(decision(&report, "early").contains("return"));
        assert!(decision(&report, "failed").contains("Ok(())"));
        assert_eq!(read(root, "tests/result.rs"), source);
    }
}

#[test]
fn explicit_relations_check_each_bound_input_permutation_and_round_trip() {
    let dir = package();
    let root = dir.path();
    let library = r#"pub fn refund(x:u8, y:u8) -> u8 { x.min(y) }
pub fn encode(x:u8) -> u8 { x.rotate_left(1) }
pub fn decode(x:u8) -> u8 { x.rotate_right(1) }
"#;
    put(root, "src/lib.rs", library);
    let source = r#"#![deny(warnings)]
use shop::{refund, encode, decode};
#[test] fn bounds() {
    let x=2; let y=3; let out=refund(x,y);
    assert!(out <= x && out <= y);
}
#[test] fn commutes() { let x=2; let y=2; assert_eq!(refund(x,y),refund(y,x)); }
#[test] fn round_trip() { let x=2; assert_eq!(decode(encode(x)), x); }
#[test] fn named() {
    let x=2; let code=encode(x); let result=decode(code); assert_eq!(x,result);
}
"#;
    put(root, "tests/relations.rs", source);
    let report = generalize(root, &["--all-tests", "--write"], 0);
    assert_eq!(report.matches("action=convert").count(), 4, "{report}");
    assert!(cargo(root, &["--test", "relations"], 0).contains("8 passed"));
    let broken = library.replace("x.min(y)", "x").replace(
        "x.rotate_right(1)",
        "if x == 0 { 1 } else { x.rotate_right(1) }",
    );
    put(root, "src/lib.rs", &broken);
    let out = cargo(root, &["--test", "relations"], 101);
    for (name, input) in [
        ("bounds", "(1, 0)"),
        ("commutes", "(1, 0)"),
        ("round_trip", "(0,)"),
        ("named", "(0,)"),
    ] {
        assert!(
            out.contains(&format!(
                "generalize verificable_generalized_{name} seed=0 input={input}"
            )),
            "{out}"
        );
    }
}

#[test]
fn suggestions_distinguish_missing_evidence_from_unsupported_code() {
    let dir = package();
    let root = dir.path();
    add_hax(root);
    let source = r#"use shop::refund;
use shop::refund as alias;
fn flip(n:u8) -> u8 { !n }
#[hax_lib::requires(n > 0)]
fn checked(n:u8) -> u8 { !n }
#[hax_lib::ensures(|r#n| r#n == n)]
fn shadow(n:u8) -> u8 { n }
#[test] fn setup() { let mut x=3; x+=1; assert_eq!(refund(x,x),x); }
#[test] fn call() { let x=3u8; assert_eq!(std::convert::identity(x),x); }
#[test] fn comparison() { let x=3; let out=refund(x,x); assert!(out == x || out == 0); }
#[test] fn fixed() { assert_eq!(refund(2,3),2); }
#[test] fn circular() { let x=3; assert_eq!(refund(x,x),alias(x,x)); }
#[test] fn unrelated() { let x=3; let y=3; assert_eq!(refund(x,x),y); }
#[test] fn changed() { let x=3; let out=refund(x,x); let r#out=x; assert_eq!(out,x); }
#[test] fn no_result() { let x=3; let _out=refund(x,x); assert_eq!(x,x); }
#[test] fn no_names() { assert_eq!(refund(2,3),refund(3,2)); }
#[test] fn repeated() { let x=3; let y=3; assert_eq!(refund(x,y),refund(y,y)); }
#[test] fn wrong_input() {
    let x=3; let y=3; let code=flip(x); let actual=flip(code); assert_eq!(actual,y);
}
#[test] fn guard() { let x=3; assert!(x > 0 && refund(x,x) == x); }
#[test] fn guarded_call() { let x=3; assert_eq!(flip(checked(x)),x); }
#[test] fn wrong_post() { assert_eq!(shadow(3),3); }
"#;
    put(root, "tests/unsupported.rs", source);
    assert!(cargo(root, &["--test", "unsupported"], 0).contains("14 passed"));
    for mode in ["--write", "--replace"] {
        let report = generalize(root, &["--all-tests", mode], 0);
        assert!(!report.contains("action=convert"), "{report}");
        for (name, reason) in [
            ("setup", "setup"),
            ("call", "call"),
            ("comparison", "comparison"),
            ("fixed", "fixed expected value"),
            ("circular", "independent"),
            ("unrelated", "input"),
            ("changed", "shadow"),
            ("no_result", "result"),
        ] {
            let line = decision(&report, name);
            assert!(
                line.split_once("reason=").unwrap().1.contains(reason),
                "{line}"
            );
        }
        assert_eq!(read(root, "tests/unsupported.rs"), source);
    }
}

#[test]
fn local_primitive_paths_cannot_shrink_the_generated_domain() {
    let dir = package();
    let root = dir.path();
    let source = r#"mod u8 {
    pub const MIN: u8 = 1;
    pub const MAX: u8 = 1;
    pub fn from(n: u8) -> u8 { assert_eq!(n, 1); n }
}
#[test] fn local() { let n=1; assert_eq!(shop::refund(n,n),u8::from(n)); }
mod nested {
    use super::*;
    #[test] fn inherited() { let n=1; assert_eq!(::shop::refund(n,n),n); }
}
"#;
    put(root, "tests/primitive.rs", source);
    assert!(cargo(root, &["--test", "primitive"], 0).contains("2 passed"));
    let report = generalize(root, &["--all-tests", "--write"], 0);
    for name in ["local", "nested::inherited"] {
        let line = decision(&report, name);
        assert!(
            line.contains("action=hold") && line.contains("scalar type"),
            "{line}"
        );
    }
    assert_eq!(read(root, "tests/primitive.rs"), source);
}

#[test]
fn mixed_outcomes_need_a_rule_for_the_same_call_before_they_can_be_extended() {
    let dir = package();
    let root = dir.path();
    let source = r#"
fn accepts(x: &u8) -> Result<(), u8> {
    if *x < 10 { Ok(()) } else { Err(*x) }
}
fn other(x: &u8) -> Result<(), u8> { accepts(x) }

#[test] fn ranges() {
    let first = 9;
    assert_eq!(accepts(&first), Ok(()));
    let second = 10;
    assert_eq!(Err(10), accepts(&second));
}
#[test] fn different_calls() {
    assert_eq!(accepts(&9), Ok(()));
    assert_eq!(other(&10), Err(10));
}
#[test] fn only_one_outcome() {
    assert_eq!(Err(10), accepts(&10));
    assert_eq!(Err(11), accepts(&11));
}
"#;
    put(root, "src/lib.rs", source);
    assert!(cargo(root, &["--lib"], 0).contains("3 passed"));
    for mode in ["--write", "--replace"] {
        let output = generalize(root, &["--all-tests", mode], 0);
        assert_eq!(
            output.matches("examples of both Ok and Err").count(),
            1,
            "{output}"
        );
        let row = output
            .lines()
            .find(|s| s.contains("function=ranges "))
            .unwrap();
        assert!(
            row.contains("action=suggest") && row.contains("independent predicate"),
            "{row}"
        );
        assert_eq!(read(root, "src/lib.rs"), source);
    }
}
