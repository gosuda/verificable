//! Unsafe code needs generated inputs and Miri. Without the pinned Miri these
//! tests check the refusal instead. CI sets VERIFICABLE_REQUIRE_MIRI.
use super::{command, json, target};
use serde_json::{Value, json as object};
use std::process::Command;

#[cfg(unix)]
const INSTALL: &str =
    "rustup toolchain install nightly-2026-11-25 --profile minimal --component miri,rust-src";

pub(super) fn miri() -> bool {
    let run = |args: &[&str]| {
        let output = Command::new("rustup")
            .args(["run", "nightly-2026-11-25"])
            .args(args)
            .output();
        output
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8(o.stdout).unwrap())
    };
    let sources = |root: String| {
        std::path::Path::new(root.trim())
            .join("lib/rustlib/src/rust/library/std/Cargo.toml")
            .is_file()
    };
    let found = run(&["cargo", "miri", "--version"]).is_some()
        && run(&["rustc", "--print", "sysroot"]).is_some_and(sources);
    assert!(
        found || std::env::var_os("VERIFICABLE_REQUIRE_MIRI").is_none(),
        "the pinned Miri is required here"
    );
    found
}

/// `past_end` returns the right count for every input. Only its last read is
/// wrong, so an ordinary test cannot fail.
const SOURCE: &str = r#"
#[hax_lib::requires(!data.is_empty())]
#[hax_lib::ensures(|n| n == data.iter().filter(|b| **b == 0).count())]
pub fn past_end(data: &[u8]) -> usize {
    let (mut n, mut p) = (0, data.as_ptr());
    for _ in 0..data.len() {
        n += usize::from(unsafe { p.read() } == 0);
        p = unsafe { p.add(1) };
    }
    std::hint::black_box(unsafe { p.read() });
    n
}

#[hax_lib::ensures(|n| n == data.iter().filter(|b| **b == 0).count())]
pub fn correct(data: &[u8]) -> usize {
    let (mut n, mut p) = (0, data.as_ptr());
    for _ in 0..data.len() {
        n += usize::from(unsafe { p.read() } == 0);
        p = unsafe { p.add(1) };
    }
    n
}

#[hax_lib::requires(i < data.len())]
#[hax_lib::ensures(|b| b == data[i])]
pub unsafe fn at(data: &[u8], i: usize) -> u8 { unsafe { *data.get_unchecked(i) } }

#[hax_lib::requires(data.len() > 1_000_000)]
pub fn filtered(data: &[u8]) -> u8 { unsafe { *data.as_ptr() } }

pub fn unchecked(data: &[u8]) -> u8 { helper(data) }
#[hax_lib::requires(!data.is_empty())]
fn helper(data: &[u8]) -> u8 { unsafe { *data.get_unchecked(0) } }

pub fn assembly(a: bool) -> bool { unsafe { std::arch::asm!("nop") }; a }
"#;

pub(super) fn method<'a>(target: &'a Value, name: &str) -> &'a Value {
    let methods = target["methods"].as_array().unwrap();
    methods.iter().find(|m| m["name"] == name).unwrap()
}

#[test]
fn miri_finds_undefined_behavior_behind_a_correct_result() {
    let past_end = ["--miri-cases", "30", "--function", "past_end"];
    let value = json(&mut command(&past_end), SOURCE);
    let found = target(&value, "past_end");
    assert_eq!(found["classes"], object!(["loop", "unsafe"]));
    // The ordinary test passes with every input, so it says nothing here.
    assert_eq!(method(found, "pbt")["status"], "passed", "{found}");
    assert_eq!(method(found, "pbt")["inputs"], 1000);
    if !miri() {
        assert_eq!(
            (&value["exit_code"], &found["missing"]),
            (&8.into(), &object!(["miri"]))
        );
        return;
    }
    assert_eq!(
        (&value["exit_code"], &found["status"]),
        (&7.into(), &"failed".into())
    );
    assert_eq!(method(found, "miri")["status"], "failed");
    let failure = &found["failure"];
    assert_eq!(
        (&failure["kind"], &failure["method"]),
        (&"undefined_behavior".into(), &"miri".into())
    );
    assert_eq!(
        (&failure["input"]["data"], &failure["shrunk"]),
        (&"[0]".into(), &true.into())
    );
    let message = failure["message"].as_str().unwrap();
    assert!(
        message.contains("memory access failed") && message.ends_with("(line 10)"),
        "{message}"
    );

    let replay = [
        "--function",
        "past_end",
        "--replay",
        failure["replay"].as_str().unwrap(),
    ];
    let again = json(&mut command(&replay), SOURCE);
    assert_eq!(again["exit_code"], 7, "{again}");
    assert_eq!(
        target(&again, "past_end")["failure"]["kind"],
        "undefined_behavior"
    );
    let fixed = SOURCE.replace("std::hint::black_box(unsafe { p.read() });", "");
    let fixed = json(&mut command(&replay), &fixed);
    assert_eq!(fixed["exit_code"], 8, "{fixed}");
    assert_eq!(
        target(&fixed, "past_end")["missing"],
        object!(["pbt", "miri"])
    );
}

#[test]
fn unsafe_code_is_only_tested_after_both_methods_ran() {
    let rest = &SOURCE[SOURCE.find("\n\n").unwrap()..];
    let value = json(&mut command(&["--miri-cases", "30"]), rest);
    assert_eq!(value["exit_code"], 7, "{value}");
    for target in value["targets"].as_array().unwrap() {
        let methods = target["methods"].as_array().unwrap();
        let names: Vec<_> = methods.iter().map(|m| &m["name"]).collect();
        assert_eq!(names, ["pbt", "miri"], "{target}");
        assert!(
            target["classes"]
                .as_array()
                .unwrap()
                .contains(&"unsafe".into())
        );
    }
    // std checks this condition itself in a debug build, so Miri is optional.
    let unchecked = &target(&value, "unchecked")["failure"];
    assert_eq!(
        (&unchecked["kind"], &unchecked["input"]["data"]),
        (&"undefined_behavior".into(), &"[]".into())
    );
    let filtered = target(&value, "filtered");
    assert_eq!(
        (&filtered["status"], &filtered["missing"]),
        (&"incomplete".into(), &object!(["pbt", "miri"]))
    );
    let installed = miri();
    for name in ["correct", "at", "helper"] {
        let target = target(&value, name);
        assert_eq!(method(target, "pbt")["inputs"], 1000);
        if installed {
            assert_eq!(
                (&target["status"], &method(target, "miri")["inputs"]),
                (&"tested".into(), &30.into())
            );
        } else {
            assert_eq!(
                (&target["status"], &target["missing"]),
                (&"incomplete".into(), &object!(["miri"]))
            );
        }
    }
    // Miri cannot interpret this, which is neither a pass nor a failure.
    let assembly = target(&value, "assembly");
    assert_eq!(
        (&assembly["status"], &assembly["missing"]),
        (&"incomplete".into(), &object!(["miri"]))
    );
    let reason = method(assembly, "miri")["reason"].as_str().unwrap();
    assert!(
        !installed || reason.contains("unsupported operation: inline assembly"),
        "{reason}"
    );
}

/// The standard library for Miri comes from the toolchain, so neither the
/// network nor the caller's Cargo settings take part.
#[test]
fn miri_needs_no_download_and_no_cargo_settings() {
    if !miri() {
        return;
    }
    let empty = tempfile::tempdir().unwrap();
    let setting = "[target.'cfg(all())']\nrunner = 'false'";
    let home = super::cargo_home(setting).unwrap();
    let mut command = command(&["--function", "correct", "--miri-cases", "3"]);
    command
        .env("MIRI_SYSROOT", empty.path().join("sysroot"))
        .env("CARGO_HOME", home.path())
        .env("HTTPS_PROXY", "http://127.0.0.1:9");
    let value = json(&mut command, SOURCE);
    let miri = method(target(&value, "correct"), "miri");
    assert_eq!(
        (&miri["status"], &miri["inputs"]),
        (&"passed".into(), &3.into()),
        "{value}"
    );
}

/// A stand-in for rustup shows what the command does without a real Miri.
#[cfg(unix)]
fn with_rustup(script: &str) -> (Value, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let rustup = dir.path().join("rustup");
    std::fs::write(
        &rustup,
        format!(
            "#!/bin/sh\ncd {:?} || exit 9\necho \"$MIRIFLAGS|$*\" >> calls\n{script}\n",
            dir.path()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&rustup, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.path().to_owned()).chain(std::env::split_paths(&path)),
    );
    let value = json(
        command(&["--function", "correct"])
            .env("CARGO", env!("CARGO"))
            .env("PATH", path.unwrap())
            .env("MIRIFLAGS", "-Zmiri-disable-validation"),
        SOURCE,
    );
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
    (value, calls)
}

#[cfg(unix)]
#[test]
fn a_missing_miri_is_named_and_nothing_is_installed() {
    let sources = "mkdir -p root/lib/rustlib/src/rust/library/std\ntouch root/lib/rustlib/src/rust/library/std/Cargo.toml";
    let cases = [
        // The toolchain is absent.
        ("exit 1".to_owned(), INSTALL, 1),
        // The toolchain has no standard library sources.
        ("echo $PWD/root".to_owned(), INSTALL, 1),
        // It has no Miri.
        (
            format!("{sources}\ncase \"$*\" in *sysroot) echo $PWD/root;; *) exit 1;; esac"),
            INSTALL,
            2,
        ),
        // Miri is there, but cannot build its standard library.
        (
            format!(
                "{sources}\ncase \"$*\" in *sysroot) echo $PWD/root;; *setup) echo no space >&2; exit 1;; esac"
            ),
            "cargo miri setup failed: no space",
            3,
        ),
    ];
    for (script, reason, count) in cases {
        let (value, calls) = with_rustup(&script);
        assert_eq!(
            (&value["status"], &value["exit_code"]),
            (&"incomplete".into(), &8.into()),
            "{value}"
        );
        let correct = target(&value, "correct");
        assert_eq!(correct["missing"], object!(["miri"]));
        assert_eq!(method(correct, "pbt")["status"], "passed");
        let miri = method(correct, "miri");
        assert_eq!(
            (&miri["status"], &miri["inputs"]),
            (&"missing".into(), &0.into())
        );
        assert!(miri["reason"].as_str().unwrap().contains(reason), "{miri}");
        assert_eq!(calls.lines().count(), count, "{calls}");
        assert!(
            !calls.contains("install") && !calls.contains("component"),
            "{calls}"
        );
        // Settings that weaken Miri must not reach it.
        assert!(
            calls
                .lines()
                .all(|l| l.starts_with("-Zmiri-ignore-leaks|run nightly-2026-11-25 ")),
            "{calls}"
        );
    }
}

/// Every pass needs its own record. A quiet success proves nothing.
#[cfg(unix)]
#[test]
fn miri_output_without_a_result_is_never_a_pass() {
    let ready = "mkdir -p root/lib/rustlib/src/rust/library/std\ntouch root/lib/rustlib/src/rust/library/std/Cargo.toml\n\
                 case \"$*\" in *sysroot) echo $PWD/root;; *--version|*setup) ;; ";
    let event = |text: &str| format!("*) printf '\\n@verificable-event {text}\\n'");
    let run = |last: &str| with_rustup(&format!("{ready}{last};; esac")).0;

    let silent = run("*) exit 0");
    assert_eq!(
        (&silent["exit_code"], &silent["error"]["kind"]),
        (&3.into(), &"evidence".into()),
        "{silent}"
    );

    let short = run(&event(
        r#"{"event":"done","inputs":1,"filtered":0,"exhaustive":false}"#,
    ));
    assert_eq!(short["exit_code"], 8, "{short}");
    let reason = &method(target(&short, "correct"), "miri")["reason"];
    assert!(
        reason.as_str().unwrap().contains("not deterministic"),
        "{reason}"
    );
}

/// Miri can print its last input and still stop with an error, for example
/// in a destructor that runs when the program ends.
#[cfg(unix)]
#[test]
fn an_error_after_the_last_event_of_miri_is_a_failure() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let sources = dir.path().join("lib/rustlib/src/rust/library/std");
    std::fs::create_dir_all(&sources).unwrap();
    std::fs::write(sources.join("Cargo.toml"), "").unwrap();
    let rustup = dir.path().join("rustup");
    let install = |ending: &str| {
        let script = format!(
            r#"#!/bin/sh
case "$*" in
  *sysroot*) echo "{}" ;;
  *"miri run"*)
    printf '\n@verificable-event %s\n' '{{"event":"case","replay":"v1-","inputs":0,"filtered":0}}'
    printf '\n@verificable-event %s\n' '{{"event":"done","inputs":1,"filtered":0,"exhaustive":false}}'
    {ending} ;;
esac
"#,
            dir.path().display()
        );
        std::fs::write(&rustup, script).unwrap();
        std::fs::set_permissions(&rustup, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    let path = std::env::var("PATH").unwrap();
    let path = format!("{}:{path}", dir.path().display());
    let source = "pub fn read(x: &u8) -> u8 { unsafe { *(x as *const u8) } }";
    let check = || {
        let limits = ["--cases", "5", "--miri-cases", "1"];
        let value = json(command(&limits).env("PATH", &path), source);
        target(&value, "read").clone()
    };
    install("exit 0");
    assert_eq!(check()["status"], "tested");
    install(r"printf '\nerror: Undefined Behavior: %s\n' 'using freed memory'; exit 1");
    let read = check();
    assert_eq!(read["status"], "failed", "{read}");
    assert_eq!(
        (&read["failure"]["kind"], &read["failure"]["method"]),
        (&"undefined_behavior".into(), &"miri".into())
    );
    let message = read["failure"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("using freed memory, after the last input"),
        "{message}"
    );
}
