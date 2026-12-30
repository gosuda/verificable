//! Compile independent edits together, then execute the same assertions on
//! both editions. The runtime rejects extra begins, missed finishes and
//! incorrect site IDs, lengths or outcomes.
use super::sites;
use std::{env, fmt::Write, fs, process::Command};

const RUNTIME: &str = r#"
pub use crate::Action;
pub fn begin(point: &str, len: Option<usize>) -> crate::Attempt {
    let attempt = crate::NEXT.take().expect("unexpected begin");
    assert_eq!((point, len), (attempt.id, attempt.len));
    attempt
}
"#;

const HARNESS: &str = r#"
#[derive(Clone, Copy)]
pub enum Action { Pass, Fail, LoseResponse, PartialWrite(usize) }
pub struct Attempt {
    pub action: Action,
    id: &'static str,
    len: Option<usize>,
    outcome: &'static str,
}
thread_local! {
    static NEXT: std::cell::Cell<Option<Attempt>> = const { std::cell::Cell::new(None) };
    static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
impl Attempt {
    pub fn finish(self, outcome: &str) {
        assert_eq!(self.outcome, outcome);
        assert!(!DONE.replace(true));
    }
}
fn run<T>(id: &'static str, action: Action, len: Option<usize>, outcome: &'static str,
          f: impl FnOnce() -> T) -> T {
    assert!(NEXT.replace(Some(Attempt { action, id, len, outcome })).is_none());
    let value = f();
    assert!(DONE.take(), "operation did not finish");
    value
}
"#;

const SYNC: &str = r#"
#[allow(non_upper_case_globals)]
const f: u8 = 0;
pub fn charge(balance: &mut u8, fee: u8) -> Result<u8, &'static str> {
    if fee == f { return Ok(*balance); }
    *balance = balance.checked_sub(fee).ok_or("declined")?;
    Ok(*balance)
}
pub fn caller(balance: &mut u8, fee: u8) -> Result<u8, &'static str> {
    charge(balance, fee)
}
#[test]
fn effects_and_errors() {
    let mut balance = 10;
    assert_eq!(run(ID, Pass, None, "returned", || caller(&mut balance, 3)), Ok(7));
    assert_eq!(run(ID, Pass, None, "returned", || caller(&mut balance, 0)), Ok(7));
    assert!(run(ID, Fail, None, "injected", || caller(&mut balance, 2)).is_err());
    assert_eq!(balance, 7);
    assert!(run(ID, LoseResponse, None, "response_lost", || caller(&mut balance, 2)).is_err());
    assert_eq!(balance, 5);
    for action in [Pass, LoseResponse] {
        assert_eq!(run(ID, action, None, "operation_error", || caller(&mut balance, 9)), Err("declined"));
    }
    assert!(run(ID, PartialWrite(1), None, "short_mismatch", || caller(&mut balance, 2)).is_err());
    assert_eq!(balance, 5);
}
"#;

const ASYNC: &str = r#"
use std::task::{Context, Poll, Waker};
pub struct Store(u8, String);
impl Store {
    pub async fn save(&mut self, accepted: bool) -> Result<&str, String> {
        self.0 += 1;
        let mut pending = true;
        std::future::poll_fn(move |_| {
            if std::mem::take(&mut pending) { Poll::Pending }
            else if accepted { Poll::Ready(Ok(())) }
            else { Poll::Ready(Err(String::from("offline"))) }
        }).await?;
        if self.0 == 1 { return Ok(&self.1); }
        Ok(&self.1)
    }
}
#[test]
fn resumes_once() {
    let mut store = Store(0, String::from("saved"));
    let mut attempt = |action, accepted, outcome| run(ID, action, None, outcome, || {
        use std::future::Future;
        let mut task = std::pin::pin!(store.save(accepted));
        let mut cx = Context::from_waker(Waker::noop());
        if !matches!(action, Fail) {
            assert!(task.as_mut().poll(&mut cx).is_pending());
            assert!(!crate::DONE.get());
        }
        let Poll::Ready(result) = task.as_mut().poll(&mut cx) else { panic!() };
        result.map(str::to_owned)
    });
    assert!(attempt(Fail, true, "injected").is_err());
    assert_eq!(attempt(Pass, true, "returned").unwrap(), "saved");
    assert!(attempt(LoseResponse, true, "response_lost").is_err());
    assert_eq!(attempt(LoseResponse, false, "operation_error").unwrap_err(), "offline");
    assert_eq!(store.0, 3);
}
#[test]
fn cancellation_has_no_return_outcome() {
    use std::future::Future;
    let mut store = Store(0, String::new());
    crate::NEXT.set(Some(crate::Attempt { action: Pass, id: ID, len: None, outcome: "returned" }));
    {
        let mut task = std::pin::pin!(store.save(true));
        assert!(task.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    }
    assert!(crate::NEXT.take().is_none());
    assert!(!crate::DONE.take());
}
"#;

const WRITE: &str = r#"
use std::io::{self, Write};
pub struct Sink(Vec<u8>);
impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(bytes);
        match bytes.first() {
            Some(0) => Err(io::ErrorKind::WriteZero.into()),
            Some(1) => Ok(1),
            _ => Ok(bytes.len()),
        }
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
#[test]
fn actual_prefix_and_count() {
    let attempt = |action, data: &[u8], outcome, expected: &[u8]| {
        let mut sink = Sink(Vec::new());
        let result = run(ID, action, Some(data.len()), outcome, || sink.write(data));
        assert_eq!(sink.0, expected);
        result
    };
    assert_eq!(attempt(Pass, b"abcd", "returned", b"abcd").unwrap(), 4);
    assert!(attempt(Fail, b"abcd", "injected", b"").is_err());
    assert!(attempt(LoseResponse, b"abcd", "response_lost", b"abcd").is_err());
    assert_eq!(attempt(PartialWrite(2), b"abcd", "partial_write", b"ab").unwrap(), 2);
    assert_eq!(attempt(PartialWrite(2), &[1, 2, 3], "short_mismatch", &[1, 2]).unwrap(), 1);
    let error = attempt(PartialWrite(2), &[0, 2, 3], "operation_error", &[0, 2]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    for n in [0, 4, usize::MAX] {
        assert!(attempt(PartialWrite(n), b"abcd", "short_mismatch", b"").is_err());
    }
}
"#;

const BORROW: &str = r#"
use std::io::Result;
pub struct Shelf<T>(T);
impl<T> Shelf<T> {
    pub fn load<'a>(&'a mut self) -> Result<&'a mut T> { Ok(&mut self.0) }
}
#[test]
fn returned_borrow() {
    let mut shelf = Shelf(10);
    *run(ID, Pass, None, "returned", || shelf.load()).unwrap() += 1;
    assert_eq!(shelf.0, 11);
}
"#;

#[test]
fn instrumented_operations_in_both_editions() {
    let mut program = HARNESS.to_owned();
    for (index, (name, input)) in [
        ("charge", SYNC),
        ("Store::save", ASYNC),
        ("Sink::write", WRITE),
        ("Shelf::load", BORROW),
    ]
    .into_iter()
    .enumerate()
    {
        let site = sites(input)
            .into_iter()
            .find(|s| s.function == name)
            .unwrap();
        let edited = site.instrument(input, RUNTIME).unwrap();
        writeln!(program, "mod case{index} {{ use crate::{{run, Action::*}}; const ID: &str = \"{}\"; {edited} }}", site.id).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("subject.rs"), program).unwrap();
    let exe = dir
        .path()
        .join(format!("subject{}", env::consts::EXE_SUFFIX));
    for edition in ["2021", "2024"] {
        let built = Command::new("rustc")
            .current_dir(dir.path())
            .args([
                "--edition",
                edition,
                "--test",
                "-Dwarnings",
                "subject.rs",
                "-o",
            ])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "Rust {edition}: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let tested = Command::new(&exe).current_dir(dir.path()).output().unwrap();
        let output = String::from_utf8_lossy(&tested.stdout);
        assert!(
            tested.status.success() && output.contains("5 passed; 0 failed"),
            "Rust {edition}: {}{}",
            output,
            String::from_utf8_lossy(&tested.stderr)
        );
        println!("Rust {edition}\n{output}");
    }
}
