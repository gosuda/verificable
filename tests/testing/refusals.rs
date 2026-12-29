//! What the analysis does not understand must end as `unsupported`, as a
//! class that needs more methods or as a program that does not compile. It
//! must never end as `tested`.
use super::{command, json, planned, run, target, unsafe_code::miri};
use serde_json::{Value, json as object};

fn unsupported(value: &Value, name: &str, reason: &str) {
    let target = target(value, name);
    assert_eq!(target["status"], "unsupported", "{target}");
    let text = target["reason"].as_str().unwrap();
    assert!(text.contains(reason), "{name}: {text}");
}

/// Ways to reach the same read past the end without a visible `unsafe`.
const HIDDEN: [(&str, &str); 12] = [
    (
        "a macro inside an impl",
        "macro_rules! accessor { ($n:ident) => { fn $n(&self) -> u32 { unsafe { *self.v.as_ptr().add(self.v.len()) } } } }
         pub struct Buf { v: Vec<u32> }
         impl Buf { accessor!(past_end); }
         pub fn touch(b: &Buf) -> usize { if b.v.len() > 0 { std::hint::black_box(b.past_end()); } b.v.len() }",
    ),
    (
        "a macro at the top level",
        "macro_rules! helper { ($n:ident) => { fn $n(v: &[u32]) -> u32 { unsafe { *v.as_ptr().add(v.len()) } } } }
         helper!(past_end);
         pub fn touch(v: &[u32]) -> usize { std::hint::black_box(past_end(v)); v.len() }",
    ),
    (
        "a default method of a trait",
        "pub struct Buf { v: Vec<u32> }
         trait Peek { fn data(&self) -> &[u32]; fn past_end(&self) -> u32 { unsafe { *self.data().as_ptr().add(self.data().len()) } } }
         impl Peek for Buf { fn data(&self) -> &[u32] { &self.v } }
         pub fn touch(b: &Buf) -> usize { std::hint::black_box(b.past_end()); b.v.len() }",
    ),
    (
        "a trait for a type of the standard library",
        "trait Peek { fn past_end(&self) -> u32; }
         impl<T: AsRef<[u32]>> Peek for T { fn past_end(&self) -> u32 { let v = self.as_ref(); unsafe { *v.as_ptr().add(v.len()) } } }
         pub fn touch(b: Vec<u32>) -> usize { std::hint::black_box(b.past_end()); b.len() }",
    ),
    (
        "an impl inside a constant",
        "pub struct Buf { v: Vec<u32> }
         const _: () = { impl Buf { fn past_end(&self) -> u32 { unsafe { *self.v.as_ptr().add(self.v.len()) } } } };
         pub fn touch(b: &Buf) -> usize { std::hint::black_box(b.past_end()); b.v.len() }",
    ),
    (
        "a destructor inside another function",
        "pub struct Buf { v: Vec<u32> }
         fn other() { impl Drop for Buf { fn drop(&mut self) { std::hint::black_box(unsafe { *self.v.as_ptr().add(self.v.len()) }); } } }
         pub fn touch(b: Buf) -> usize { b.v.len() }",
    ),
    (
        "a destructor inside a method",
        "pub struct Buf { v: Vec<u32> }
         pub struct Other;
         impl Other { fn other(&self) { impl Drop for Buf { fn drop(&mut self) { std::hint::black_box(unsafe { *self.v.as_ptr().add(self.v.len()) }); } } } }
         pub fn touch(b: Buf) -> usize { b.v.len() }",
    ),
    (
        "a destructor inside a method of a trait",
        "pub struct Buf { v: Vec<u32> }
         pub struct Other;
         impl Clone for Other { fn clone(&self) -> Self { impl Drop for Buf { fn drop(&mut self) { std::hint::black_box(unsafe { *self.v.as_ptr().add(self.v.len()) }); } } Other } }
         pub fn touch(b: Buf) -> usize { b.v.len() }",
    ),
    (
        "a destructor in the argument of a macro",
        "pub struct Buf { v: Vec<u32> }
         fn other() { assert!({ impl Drop for Buf { fn drop(&mut self) { std::hint::black_box(unsafe { *self.v.as_ptr().add(self.v.len()) }); } } true }); }
         pub fn touch(b: Buf) -> usize { b.v.len() }",
    ),
    (
        "a destructor for another name of the type",
        "pub struct Buf { v: Vec<u32> }
         type Other = Buf;
         impl Drop for Other { fn drop(&mut self) { std::hint::black_box(unsafe { *self.v.as_ptr().add(self.v.len()) }); } }
         pub fn touch(b: Buf) -> usize { b.v.len() }",
    ),
    (
        "the contract",
        "#[hax_lib::ensures(|r| { std::hint::black_box(unsafe { *v.as_ptr().add(v.len()) }); r == v.len() })]
         pub fn touch(v: &[u32]) -> usize { v.len() }",
    ),
    (
        "a macro that another macro calls",
        "macro_rules! inner { ($v:expr) => { unsafe { *$v.as_ptr().add($v.len()) } } }
         macro_rules! outer { ($v:expr) => { inner!($v) } }
         pub fn touch(v: &[u32]) -> usize { std::hint::black_box(outer!(v)); v.len() }",
    ),
];

#[test]
fn hidden_unsafe_code_needs_miri() {
    for (what, source) in HIDDEN {
        let value = planned(source);
        let touch = target(&value, "touch");
        assert_eq!(touch["classes"], object!(["unsafe"]), "{what}: {touch}");
        assert_eq!(touch["missing"], object!(["pbt", "miri"]), "{what}");
    }
    // The ordinary run of such a program passes, so only Miri can tell.
    let limits = ["--cases", "20", "--miri-cases", "20", "--function", "touch"];
    let value = json(&mut command(&limits), HIDDEN[0].1);
    let touch = target(&value, "touch");
    match miri() {
        true => assert_eq!(touch["failure"]["kind"], "undefined_behavior", "{touch}"),
        false => assert_eq!(touch["missing"], object!(["miri"]), "{touch}"),
    }
}

/// A method without unsafe code stays testable next to one that has it.
#[test]
fn unsafe_code_that_is_not_reached_needs_no_miri() {
    let source = r"
use std::fmt::Write;
use std::{collections::BTreeMap, fs::File, io, thread::{self, spawn}};
pub struct Buf { v: Vec<u32> }
#[hax_lib::attributes]
impl Buf {
    pub fn len(&self) -> usize { self.v.len() }
    #[hax_lib::requires(i < self.v.len())]
    pub unsafe fn at(&self, i: usize) -> u32 { unsafe { raw(&self.v, i) } }
    pub fn save(&self) -> io::Result<File> { File::create(rand::name()) }
}
#[hax_lib::requires(i < v.len())]
unsafe fn raw(v: &[u32], i: usize) -> u32 { unsafe { *v.as_ptr().add(i) } }
pub fn list(v: &[u8]) -> String {
    let mut out = String::new();
    for x in v { write!(out, std::concat!(core::stringify!(a), {}), x).unwrap(); }
    out
}
pub fn sorted(v: &[u8]) -> usize { v.iter().map(|x| (x, x)).collect::<BTreeMap<_, _>>().len() }
pub fn start() { thread::sleep(std::time::Duration::ZERO); spawn(|| {}); }
"
    .replace("std::concat!(core::stringify!(a), {})", "\"{}\"");
    let value = json(&mut command(&["--cases", "50"]), &source);
    for name in ["Buf::len", "list", "sorted"] {
        let target = target(&value, name);
        assert_eq!(target["status"], "tested", "{value}");
        assert_ne!(target["classes"], object!(["unsafe"]), "{target}");
    }
    assert_eq!(target(&value, "Buf::at")["classes"], object!(["unsafe"]));
    unsupported(&value, "Buf::save", "`rand`");
    unsupported(&value, "start", "std::thread::spawn");
}

#[test]
fn functions_that_the_analysis_cannot_select_are_listed() {
    let source = r"
macro_rules! method { ($n:ident) => { pub fn $n(&self) -> u8 { self.v[0] } } }
macro_rules! block { () => { impl Buf { pub fn second(&self) -> u8 { self.v[1] } } } }
pub struct Buf { v: Vec<u8> }
impl Buf { method!(first); pub const LAST: fn(&Buf) -> u8 = |b| b.v[9]; pub fn len(&self) -> usize { self.v.len() } }
const _: () = { impl Buf { pub fn third(&self) -> u8 { self.v[2] } } };
pub fn outer() { impl Buf { pub fn fourth(&self) -> u8 { self.v[3] } } }
pub fn calls() { block!(); }
pub const TABLE: [fn(&[u8]) -> u8; 1] = [|v| v[0]];
pub static ENTRY: fn(&[u8]) -> u8 = { fn entry(v: &[u8]) -> u8 { v[0] } entry };
trait Later { method!(fifth); }
#[derive(Clone, serde::Serialize)]
pub struct Outside(u8);
#[derive(Clone, Debug, PartialEq)]
#[repr(transparent)]
pub struct Plain(u8);
";
    let value = json(&mut command(&["--cases", "20"]), source);
    assert_eq!(value["exit_code"], 8, "{value}");
    for (name, reason) in [
        ("Buf::method!", "macro"),
        ("Buf::LAST", "constant"),
        ("Buf::third", "inside another item"),
        ("outer::Buf::fourth", "inside another item"),
        ("calls::block!", "macro"),
        ("const TABLE", "constant"),
        ("static ENTRY", "constant"),
        ("trait Later", "macro"),
        ("struct Outside", "macro"),
    ] {
        unsupported(&value, name, reason);
    }
    let names: Vec<_> = value["targets"].as_array().unwrap().iter().collect();
    assert!(names.iter().all(|t| t["name"] != "struct Plain"), "{value}");
    assert_eq!(names.len(), 12, "{value}");
    for name in ["Buf::len", "outer", "calls"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
}

/// The function around it can pass without showing the defect inside.
#[test]
fn a_function_inside_another_one_is_listed_and_not_run() {
    const HIDDEN: &str = r"fn hidden(x: u8) -> u8 { if x > 100 { 0 } else { x } }";
    const G: &str = "let mut i = 0; while i < 3 { i += 1; } i & hidden(x)";
    let inside = |contract: &str| format!("pub fn g(x: u8) -> u8 {{\n{contract}\n{HIDDEN} {G} }}");
    let ensures = "#[hax_lib::ensures(|r| r == x)]";
    for (source, line) in [
        (inside(ensures), 2),
        (inside("#[hax_lib::requires(x < 10)]"), 2),
        (inside(""), 3),
    ] {
        let value = json(&mut command(&[]), &source);
        assert_eq!(
            (&value["exit_code"], &value["status"]),
            (&8.into(), &"incomplete".into()),
            "{value}"
        );
        let targets = value["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 2, "{value}");
        let g = target(&value, "g");
        assert_eq!(g["status"], "tested", "{g}");
        assert_eq!(g["methods"][0]["exhaustive"], true, "{g}");
        // The result of `g` alone also says that a contract was left out.
        let note = object!(["the contract of a function inside it was not checked"]);
        let expected = if line == 2 { note } else { object!([]) };
        assert_eq!(g["notes"], expected, "{g}");
        unsupported(&value, "g::hidden", "inside another function");
        let hidden = target(&value, "g::hidden");
        assert_eq!(hidden["line"], line, "{hidden}");
        assert_eq!(hidden["methods"], object!([]), "{hidden}");

        let output = run(&mut command(&[]), &source);
        assert_eq!(output.status.code(), Some(8));
        let text = String::from_utf8(output.stdout).unwrap();
        for part in [
            "tested g line=1 class=loop",
            &format!("\nunsupported g::hidden line={line}: a function inside another function"),
            "1 unsupported",
        ] {
            assert!(text.contains(part), "{part:?} is missing in\n{text}");
        }
    }

    // One function can still be selected, with the names from the list.
    let only = |name: &str| run(&mut command(&["--function", name]), &inside(ensures));
    assert_eq!(only("g").status.code(), Some(6));
    assert_eq!(only("g::hidden").status.code(), Some(2));
    let missing = String::from_utf8(only("hidden").stderr).unwrap();
    assert!(missing.contains("no function named hidden"), "{missing}");

    // The same code at the top level, wrong and right.
    let outside = format!("{ensures}\n{HIDDEN}\npub fn g(x: u8) -> u8 {{ {G} }}");
    for (source, code, status) in [
        (
            outside.replace("{ if", "{ for _ in 0..1 {} if"),
            7,
            "failed",
        ),
        (
            outside
                .replace("{ if", "{ for _ in 0..1 {} if")
                .replace("{ 0 }", "{ x }"),
            6,
            "tested",
        ),
    ] {
        let value = json(&mut command(&[]), &source);
        assert_eq!(value["exit_code"], code, "{value}");
        assert_eq!(value["targets"].as_array().unwrap().len(), 2, "{value}");
        assert_eq!(target(&value, "g")["status"], "tested", "{value}");
        let hidden = target(&value, "hidden");
        assert_eq!(hidden["status"], status, "{hidden}");
        if code == 7 {
            assert_eq!(hidden["failure"]["kind"], "ensures_violated", "{hidden}");
            assert_eq!(hidden["failure"]["input"]["x"], "101", "{hidden}");
        }
    }
}

/// Scopes can reuse a name. Every place has its own entry, and none of them
/// takes the place of a function that can be tested.
#[test]
fn functions_in_every_kind_of_block_have_their_own_entries() {
    let source = r"
macro_rules! make { ($n:ident) => { fn $n(x: u8) -> u8 { x } } }
macro_rules! id { ($e:expr) => { $e } }
pub fn g(x: u8) -> u8 {
    fn same(x: u8) -> u8 { fn deep(x: u8) -> u8 { x } deep(x) }
    if x > 3 { fn same(x: u8) -> u8 { x } return same(x); }
    let c = |x: u8| { fn same(x: u8) -> u8 { x } same(x) };
    assert!({ fn check() -> bool { true } check() });
    let v = vec![{ fn one() -> u8 { 1 } one() }; 3];
    make!(made);
    trait T { fn given(&self) -> u8 { 1 } fn open(&self); }
    mod m { pub fn a() {} }
    struct Buf; impl Buf { const N: u8 = 3; fn len(&self) -> u8 { Self::N } }
    let f: fn(u8) -> u8 = same;
    c(f(x)) & made(v[0]) & Buf.len() & id!(3)
}
pub fn same(v: &[u8]) -> usize { let mut n = 0; for _ in v { n += 1 } n }
pub struct Buf { v: Vec<u8> }
#[hax_lib::attributes]
impl Buf {
    #[hax_lib::ensures(|r| { fn count(v: &[u8]) -> usize { v.len() } r == count(&self.v) })]
    pub fn len(&self) -> usize { fn same(x: usize) -> usize { x } same(self.v.len()) }
}
impl Clone for Buf { fn clone(&self) -> Self { fn same(b: &Buf) -> Buf { Buf { v: b.v.to_vec() } } same(self) } }
const _: () = { fn same() {} struct Buf; impl Buf { fn len(&self) {} } };
";
    let value = json(&mut command(&["--cases", "20"]), source);
    assert_eq!(value["exit_code"], 8, "{value}");
    let targets = value["targets"].as_array().unwrap();
    let listed: Vec<_> = targets
        .iter()
        .map(|t| {
            let text = |name: &str| t[name].as_str().unwrap();
            (text("status"), text("name"), t["line"].as_u64().unwrap())
        })
        .collect();
    let expected = [
        ("tested", "g", 4),
        ("unsupported", "g::same", 5),
        ("unsupported", "g::same::deep", 5),
        ("unsupported", "g::same", 6),
        ("unsupported", "g::same", 7),
        ("unsupported", "g::check", 8),
        ("unsupported", "g::vec!", 9),
        ("unsupported", "g::make!", 10),
        ("unsupported", "g::T::given", 11),
        ("unsupported", "g::m::a", 12),
        ("unsupported", "g::Buf::len", 13),
        ("tested", "same", 17),
        ("tested", "Buf::len", 21),
        ("unsupported", "Buf::len::count", 21),
        ("unsupported", "Buf::len::same", 22),
        ("unsupported", "Buf::clone", 24),
        ("unsupported", "Buf::clone::same", 24),
        ("unsupported", "same", 25),
        ("unsupported", "Buf::len", 25),
    ];
    assert_eq!(listed, expected);
    // An inner function with the same name is not another candidate.
    for name in ["same", "Buf::len"] {
        let value = json(&mut command(&["--cases", "20", "--function", name]), source);
        assert_eq!(value["exit_code"], 6, "{value}");
        assert_eq!(value["targets"].as_array().unwrap().len(), 1, "{value}");
    }
}

/// A value that is only built must not end the program without a result.
#[test]
fn a_destructor_that_fails_is_a_failure_with_its_input() {
    let source = r"
pub struct Buf { v: Vec<u32> }
impl Drop for Buf { fn drop(&mut self) { assert!(self.v.len() < 3) } }
pub fn touch(b: Buf) -> usize { b.v.len() }
";
    let value = json(&mut command(&["--function", "touch"]), source);
    let failure = &target(&value, "touch")["failure"];
    assert_eq!(
        (&failure["kind"], &failure["input"]["b"]),
        (&"function_panicked".into(), &"Buf { v: [0, 0, 0] }".into()),
        "{value}"
    );
}

/// Every way to write a path must lead to the same decision.
#[test]
fn names_are_followed_to_the_real_item() {
    let refused = [
        (
            "use std::thread::spawn; pub fn f(x: u8) { spawn(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "use std::thread as t; pub fn f(x: u8) { t::spawn(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "use std::{thread::{self as t, Builder as B}}; pub fn f(x: u8) { B::new(); }",
            "std::thread::Builder",
        ),
        (
            "use std as s; use s::thread as t; use t::spawn as go; pub fn f(x: u8) { go(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "use std::thread::*; pub fn f(x: u8) { spawn(|| {}); }",
            "std::thread::*",
        ),
        ("use std::*; pub fn f(x: u8) { }", "std::*"),
        (
            "pub fn f(x: u8) { use std::thread::{spawn as go}; go(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "pub fn f(x: u8) { use std::thread as t; t::spawn(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "mod m { pub use std::thread as t; } pub fn f(x: u8) { m::t::spawn(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "type B = std::thread::Builder; pub fn f(x: u8) { B::new(); }",
            "std::thread::Builder",
        ),
        (
            "pub fn f(x: u8) { ::std::thread::spawn(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "pub fn f(x: u8) { self::go(); } use std::thread::spawn as other; fn go() { other(|| {}); }",
            "std::thread::spawn",
        ),
        (
            "macro_rules! m { ($a:ident) => { $a::spawn(|| {}) } } use std::thread; pub fn f(x: u8) { m!(thread); }",
            "order",
        ),
        (
            "macro_rules! m { ($a:path) => { { use $a as t; t(|| {}) } } } pub fn f(x: u8) { m!(g); }",
            "`use`",
        ),
        (
            "#[hax_lib::ensures(|_| std::thread::spawn(|| {}).join().is_ok())] pub fn f(x: u8) { }",
            "std::thread::spawn",
        ),
        // Effects that remain for the next input.
        (
            "use std::fs as disk; pub fn f(x: u8) { disk::write(\"a\", \"b\"); }",
            "std::fs::write",
        ),
        (
            "use std::net::{TcpStream as S}; pub fn f(x: u8) { S::connect(\"a\"); }",
            "std::net::TcpStream",
        ),
        (
            "use std::process::{exit, Command as C}; pub fn f(x: u8) { C::new(\"a\"); }",
            "std::process::Command",
        ),
        (
            "use std::os::unix as u; pub fn f(x: u8) { u::process::parent_id(); }",
            "std::os::unix",
        ),
        (
            "use std::env::set_current_dir as cd; pub fn f(x: u8) { cd(\"/\"); }",
            "std::env::set_current_dir",
        ),
        (
            "use std::sync::atomic::*; static N: AtomicU8 = AtomicU8::new(0); use N as M; pub fn f(x: u8) { M.load(Ordering::SeqCst); }",
            "static N",
        ),
        (
            "static mut N: u8 = 0; pub fn f(x: u8) { let _ = &raw const N; }",
            "static N",
        ),
        (
            "pub fn f(x: u8) { static N: std::sync::Mutex<u8> = std::sync::Mutex::new(0); }",
            "static N",
        ),
        (
            "pub fn f(x: u8) { std::thread_local! { static N: u8 = 0; } }",
            "thread_local",
        ),
        (
            "thread_local! { static N: u8 = 0; } pub fn f(x: u8) { N.with(|n| *n); }",
            "thread_local",
        ),
        (
            "pub struct P { n: std::cell::OnceCell<u8> } static N: P = todo!(); pub fn f(x: u8) { let _ = &N; }",
            "static N",
        ),
        // Code that is not in the file, or that only the compiler can see.
        (
            "pub fn f(x: u8) { include!(\"other.rs\"); }",
            "include!, whose file is not in the test program",
        ),
        (
            "pub fn f(x: u8) { option_env!(\"PATH\"); }",
            "option_env!, whose variable",
        ),
        ("pub fn f(x: u8) { vector![1]; }", "vector!"),
        (
            "extern crate std as other; pub fn f(x: u8) { other::thread::spawn(|| {}); }",
            "extern crate",
        ),
    ];
    for (source, reason) in refused {
        unsupported(&planned(source), "f", reason);
    }
    for tasks in [
        "use std::sync::Barrier as B; pub async fn f(x: u8) { B::new(1); }",
        "use std::sync as s; use s::Barrier; pub async fn f(x: u8) { Barrier::new(1); }",
        "pub async fn f(x: u8) { use std::sync as s; s::Barrier::new(1); }",
    ] {
        unsupported(&planned(tasks), "f", "std::sync::Barrier");
    }
    unsupported(
        &planned("use tokio as t; pub async fn f(x: u8) { t::task::spawn_blocking(|| {}); }"),
        "f",
        "tokio::task::spawn_blocking",
    );
    // The same names with another meaning, and what stays the same in every run.
    for source in [
        "mod thread { pub fn spawn(x: u8) -> u8 { x } } pub fn f(x: u8) { thread::spawn(x); }",
        "struct Pool; impl Pool { fn spawn(&self) {} fn scope(&self) {} } pub fn f(x: u8) { Pool.spawn(); Pool.scope(); }",
        "pub fn f(x: f64) -> f64 { let std = x.sqrt(); std }",
        "use std::{thread, process}; pub fn f(x: u8) { thread::yield_now(); if x == 1 { process::exit(1) } }",
        "use std::net::Ipv4Addr; pub fn f(x: u32) -> Ipv4Addr { Ipv4Addr::from(x) }",
        "pub fn f(x: u8) -> bool { use std::cmp::Ordering::*; matches!(x.cmp(&3), Less | Equal) }",
        "struct P(u8, Option<&'static str>); static ALL: [P; 1] = [P(1, None)]; pub fn f(x: u8) -> bool { ALL[0].0 == x }",
        "pub fn f(x: u8) -> &'static str { static NAMES: &[&str] = &[\"a\"]; NAMES[0] }",
        "extern crate alloc; use alloc::vec::Vec; pub fn f(x: u8) -> Vec<u8> { alloc::vec![x] }",
        "macro_rules! max { ($t:ty) => { <$t>::MAX } } pub fn f(x: i8) -> i8 { max!(i8) }",
    ] {
        let value = planned(source);
        assert_eq!(
            target(&value, "f")["missing"],
            object!(["pbt"]),
            "{source}: {value}"
        );
    }
}

/// `x` in `ensures` is the value before the call, also behind a `Cell`.
#[test]
fn shared_arguments_keep_their_value_from_before_the_call() {
    let source = r"
use std::{cell::{Cell, RefCell}, sync::{Arc, Mutex, RwLock, atomic::{AtomicU32, Ordering::SeqCst}}};
#[hax_lib::ensures(|r| r == c.get())]
pub fn right(c: &Cell<u32>) -> u32 { c.replace(c.get().wrapping_add(1)) }
#[hax_lib::ensures(|r| r == c.get())]
pub fn wrong(c: &Cell<u32>) -> u32 { c.set(c.get().wrapping_add(1)); c.get() }

pub enum Slot { Empty, Full { left: Arc<Mutex<Vec<u8>>>, right: Option<RwLock<[RefCell<u8>; 2]>> } }
pub struct Store { slots: Vec<Slot>, uses: AtomicU32 }
impl Store {
    fn total(&self) -> usize {
        self.slots.iter().map(|slot| match slot {
            Slot::Empty => 0,
            Slot::Full { left, right } => left.lock().unwrap().len()
                + right.as_ref().map_or(0, |r| usize::from(*r.read().unwrap()[1].borrow())),
        }).sum()
    }
    #[hax_lib::requires(self.uses.load(SeqCst) < 100)]
    #[hax_lib::ensures(|added| future(self).total() == self.total() + added
        && future(self).uses.load(SeqCst) == self.uses.load(SeqCst) + 1)]
    pub fn push(&self, x: u8) -> usize {
        self.uses.fetch_add(1, SeqCst);
        let mut added = 0;
        for slot in &self.slots {
            if let Slot::Full { left, .. } = slot { left.lock().unwrap().push(x); added += 1; }
        }
        added
    }
}

/// Without a cell, the argument itself is compared, not a copy.
#[hax_lib::ensures(|r| r.is_none_or(|r| std::ptr::eq(r, &v[0])))]
pub fn first(v: &[u32]) -> Option<&u32> { v.first() }
";
    let value = json(&mut command(&["--cases", "300"]), source);
    for name in ["right", "Store::push", "first"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
    let failure = &target(&value, "wrong")["failure"];
    assert_eq!(
        (&failure["kind"], &failure["input"]["c"], &failure["result"]),
        (
            &"ensures_violated".into(),
            &"Cell::new(0)".into(),
            &"1".into()
        ),
        "{value}"
    );
    // A copy has another address and owner, so such a contract has no answer.
    for (source, reason) in [
        (
            "use std::cell::Cell; #[hax_lib::ensures(|r| std::ptr::eq(r, c))] pub fn f(c: &Cell<u8>) -> &Cell<u8> { c }",
            "ptr::eq",
        ),
        (
            "use std::sync::Arc; #[hax_lib::ensures(|r| Arc::ptr_eq(&r, &c))] pub fn f(c: Arc<u8>) -> Arc<u8> { c }",
            "ptr_eq",
        ),
        (
            "#[hax_lib::ensures(|_| future(v).len() == 1)] pub fn f(v: &[u8]) { }",
            "future(v)",
        ),
    ] {
        unsupported(&planned(source), "f", reason);
    }
}

#[test]
fn a_length_limit_is_part_of_the_result() {
    let source = r"
#[hax_lib::ensures(|n| n as usize == v.len())]
pub fn count(v: &[()]) -> u8 { let mut n = 0u8; for _ in v { n += 1 } n }
#[hax_lib::ensures(|n| n as usize == v.len())]
pub fn long(v: &[u8]) -> u8 { let mut n = 0u8; for _ in v { n += 1 } n }
pub fn units(v: &[()]) { for _ in v {} }
pub fn mixed(v: &[()], b: u8) { for _ in v { std::hint::black_box(b); } }
pub fn pair(a: bool, b: Option<bool>) { for _ in 0..1 { std::hint::black_box((a, b)); } }
pub struct Name { text: String }
pub fn name(n: &Name) { for _ in n.text.chars() {} }
";
    let value = json(&mut command(&[]), source);
    assert_eq!(value["exit_code"], 7, "{value}");
    // Only a slice with at least 256 elements fails.
    for (name, input) in [("count", "[(); 256]"), ("long", "[0; 256]")] {
        let failure = &target(&value, name)["failure"];
        assert_eq!(
            (&failure["input"]["v"], &failure["shrunk"]),
            (&input.into(), &true.into()),
            "{failure}"
        );
        assert!(failure["replay"].as_str().unwrap().len() < 20, "{failure}");
    }
    // Longer slices are possible, so these are not all inputs.
    let method = |name: &str| target(&value, name)["methods"][0].clone();
    assert_eq!(target(&value, "units")["status"], "incomplete", "{value}");
    assert_eq!(
        (&method("units")["inputs"], &method("units")["exhaustive"]),
        (&301.into(), &false.into())
    );
    assert_eq!(
        (&method("mixed")["status"], &method("mixed")["exhaustive"]),
        (&"passed".into(), &false.into())
    );
    assert_eq!(
        (&method("pair")["inputs"], &method("pair")["exhaustive"]),
        (&6.into(), &true.into())
    );
    for (name, limit) in [
        ("count", object!(300)),
        ("mixed", object!(300)),
        ("name", object!(300)),
        ("pair", Value::Null),
    ] {
        assert_eq!(target(&value, name)["max_length"], limit, "{value}");
    }
}
