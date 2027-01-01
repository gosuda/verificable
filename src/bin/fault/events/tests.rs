use super::*;
use std::env;

const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn child_name() -> String {
    format!("{}::exercise", module_path!().split_once("::").unwrap().1)
}

// Use libtest itself so independent processes see only the configured command
// environment. Never change the environment of other tests in this process.
fn child(case: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", &child_name(), "--ignored", "--test-threads=1"])
        .env("VERIFICABLE_EVENT_CASE", case);
    command
}

fn run(capture: &Capture, case: &str) {
    let mut command = child(case);
    capture.configure(&mut command);
    check(command);
}

fn check(mut command: Command) {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
}

#[test]
#[ignore = "invoked in an isolated test process"]
fn exercise() {
    mod rt {
        include!("wire.rs");
        include!("runtime.rs");

        pub(super) fn duplicate_starts(attempt: &Attempt) -> File {
            let recording = attempt.recording.as_ref().unwrap();
            recording.starts.file().try_clone().unwrap()
        }
    }
    use rt::{Action::*, begin};
    let case = env::var("VERIFICABLE_EVENT_CASE").unwrap();
    let attempt = begin(&"a".repeat(64), None);
    assert!(matches!(attempt.action, Pass));
    attempt.finish("returned");

    match case.as_str() {
        "pass" => {
            let call = begin(ID, None);
            assert!(matches!(call.action, Pass));
            call.finish("returned");
        }
        "retry" => {
            begin(ID, Some(0)).finish("operation_error");
            check(child("fail"));
            begin(ID, Some(5)).finish("returned");
        }
        "fail" => {
            let call = begin(ID, None);
            assert!(matches!(call.action, Fail));
            call.finish("injected");
        }
        "lost" | "error" => {
            let call = begin(ID, None);
            assert!(matches!(call.action, LoseResponse));
            call.finish(if case == "lost" {
                "response_lost"
            } else {
                "operation_error"
            });
        }
        "partial_write" | "short_mismatch" | "operation_error" => {
            let call = begin(ID, Some(4));
            assert!(matches!(call.action, PartialWrite(3)));
            call.finish(&case);
        }
        "invalid_prefix" => {
            let call = begin(ID, Some(3));
            assert!(matches!(call.action, Pass));
            call.finish("returned");
        }
        "unnamed" => std::thread::spawn(|| begin(ID, None).finish("returned"))
            .join()
            .unwrap(),
        "sequential" => {
            let first = begin(ID, None);
            let retained = rt::duplicate_starts(&first);
            first.finish("returned");
            // An idle handle can reacquire its own lock on some systems.
            // Check from an independent open while the duplicate is alive.
            let path = Path::new(&env::var_os(DIRECTORY).unwrap()).join("starts");
            drop(wire::JournalLock::acquire(open(&path).unwrap()).unwrap());
            let second = begin(ID, None);
            assert!(matches!(second.action, Fail));
            second.finish("injected");
            drop(retained);
        }
        "overlap" | "warm_overlap" => {
            if case == "warm_overlap" {
                begin(ID, None).finish("returned");
            }
            let first = begin(ID, None);
            std::thread::spawn(|| begin(ID, None).finish("returned"))
                .join()
                .unwrap();
            first.finish("returned");
        }
        "unfinished" => drop(begin(ID, None)),
        "unknown" => begin(ID, None).finish("arbitrary application data"),
        "limit" => {
            for _ in 1..MAX_CALLS {
                begin(ID, None).finish("returned");
            }
            begin(ID, None).finish("injected");
        }
        _ => panic!("unknown fixture"),
    }
}

#[test]
fn shares_numbers_across_binaries_and_children_but_resets_for_each_run() {
    let mut unconfigured = child("pass");
    unconfigured.env_remove(DIRECTORY).env_remove(POLICY);
    check(unconfigured);
    for _ in 0..2 {
        let capture = Capture::new(ID, Some((3, Action::Fail))).unwrap();
        assert!(capture.read().unwrap().is_empty());
        run(&capture, "pass");
        run(&capture, "retry");
        run(&capture, "unnamed");
        let calls = capture.read().unwrap();
        let tuples: Vec<_> = calls
            .iter()
            .map(|c| (c.nth, c.len, c.outcome.as_str()))
            .collect();
        assert_eq!(
            tuples,
            [
                (1, None, "returned"),
                (2, Some(0), "operation_error"),
                (3, None, "injected"),
                (4, Some(5), "returned"),
                (5, None, "returned"),
            ]
        );
        assert_eq!(calls[0].test, Some(child_name()));
        let exe = env::current_exe().unwrap();
        assert_eq!(
            calls[0].binary.as_deref(),
            exe.file_name().unwrap().to_str()
        );
        assert_eq!(calls[4].test, None);
        assert_eq!(calls[4].binary, None);
    }
}

#[test]
fn preserves_natural_errors_and_distinguishes_a_short_write() {
    for (action, case, expected) in [
        (Action::LoseResponse, "lost", "response_lost"),
        (Action::LoseResponse, "error", "operation_error"),
        (Action::PartialWrite(3), "partial_write", "partial_write"),
        (Action::PartialWrite(3), "short_mismatch", "short_mismatch"),
        (
            Action::PartialWrite(3),
            "operation_error",
            "operation_error",
        ),
    ] {
        let capture = Capture::new(ID, Some((1, action))).unwrap();
        run(&capture, case);
        let calls = capture.read().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].outcome, expected);
    }
}

#[test]
fn rejects_invalid_rules_and_never_injects_an_invalid_prefix() {
    for id in ["", &"a".repeat(63), &"g".repeat(64), &ID.to_uppercase()] {
        assert!(Capture::new(id, None).is_err());
    }
    for rule in [
        (0, Action::Fail),
        (MAX_CALLS + 1, Action::Fail),
        (1, Action::PartialWrite(0)),
    ] {
        assert!(Capture::new(ID, Some(rule)).is_err());
    }
    for (size, case) in [(3, "invalid_prefix"), (4, "invalid_prefix"), (1, "pass")] {
        let capture = Capture::new(ID, Some((1, Action::PartialWrite(size)))).unwrap();
        run(&capture, case);
        assert!(capture.read().unwrap_err().contains(wire::INCOMPATIBLE));
    }
}

#[test]
fn a_duplicate_descriptor_does_not_extend_an_attempt_past_finish() {
    let capture = Capture::new(ID, Some((2, Action::Fail))).unwrap();
    run(&capture, "sequential");
    let calls = capture.read().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].outcome, "returned");
    assert_eq!(calls[1].outcome, "injected");
}

#[test]
fn interrupted_overlapping_and_unexpected_events_invalidate_the_run() {
    for case in ["unfinished", "overlap", "warm_overlap", "unknown"] {
        let capture = Capture::new(ID, None).unwrap();
        run(&capture, case);
        assert!(capture.read().is_err());
        run(&capture, "pass");
        assert!(capture.read().is_err());
        for file in fs::read_dir(capture.dir.path()).unwrap() {
            let text = fs::read_to_string(file.unwrap().path()).unwrap();
            assert!(!text.contains("arbitrary application data"));
        }
    }
    let capture = Capture::new(ID, None).unwrap();
    let held =
        wire::JournalLock::acquire(open(&capture.dir.path().join("starts")).unwrap()).unwrap();
    let retained = held.file().try_clone().unwrap();
    assert!(capture.read().is_err());
    run(&capture, "pass");
    drop(held);
    assert!(capture.read().unwrap_err().contains(wire::BUSY));
    drop(retained);
}

#[test]
fn never_accepts_a_truncated_or_corrupt_history() {
    let capture = Capture::new(ID, None).unwrap();
    let dir = capture.dir.path().to_owned();
    run(&capture, "pass");
    fs::write(dir.join("finishes"), "").unwrap();
    assert!(capture.read().is_err());
    fs::write(dir.join("starts"), "").unwrap();
    assert!(capture.read().is_err());
    for row in [
        "1 - - returned", // Old format, missing the executable field.
        "2 - - - returned",
        "1 01 - - returned",
        "1 - - - injected",
        "1 - bad::1 - returned",
        "1 - - - unexpected",
        "1 - - - returned extra",
        "1 - - unknown returned",
        "1 - t ../target returned",
        "1 - t .. returned",
    ] {
        for file in ["starts", "finishes"] {
            fs::write(dir.join(file), format!("{row:<SLOT$}")).unwrap();
        }
        assert!(capture.read().is_err(), "{row}");
    }
    fs::remove_file(dir.join("starts")).unwrap();
    assert!(capture.read().is_err());
    drop(capture);
    assert!(!dir.exists());
}

#[test]
fn verifies_reservation_bytes_beyond_the_runtime_header_and_rejects_oversized_files() {
    let capture = Capture::new(ID, None).unwrap();
    let dir = capture.dir.path();
    let count = POLICY_BYTES + 1;
    let records: String = (1..=count)
        .map(|i| {
            let row = format!("{i} - t test-binary returned");
            format!("{row:<SLOT$}")
        })
        .collect();
    for file in ["starts", "finishes"] {
        fs::write(dir.join(file), &records).unwrap();
    }
    let policy = dir.join("policy");
    let state = format!("{}\n{}", capture.policy, ".".repeat(count));
    fs::write(&policy, &state).unwrap();
    assert_eq!(capture.read().unwrap().len(), count);
    let mut corrupt = state.clone().into_bytes();
    *corrupt.last_mut().unwrap() = b'x';
    fs::write(&policy, corrupt).unwrap();
    assert!(capture.read().is_err());
    fs::write(&policy, &state).unwrap();
    let finishes = open(&dir.join("finishes")).unwrap();
    finishes.set_len((MAX_CALLS * SLOT + 1) as u64).unwrap();
    assert!(capture.read().is_err());
    finishes.set_len(records.len() as u64).unwrap();
    fs::write(
        &policy,
        format!("{}\n{}", capture.policy, ".".repeat(MAX_CALLS + 1)),
    )
    .unwrap();
    assert!(capture.read().is_err());
}

#[test]
fn maximum_length_labels_and_lengths_fit_the_last_slot() {
    let capture = Capture::new(ID, None).unwrap();
    let label = "t".repeat(128);
    let binary = "x".repeat(255);
    let text = format!(
        "{MAX_CALLS} {} {label} {binary} operation_error",
        usize::MAX
    );
    assert!(text.len() <= SLOT);
    let call = capture
        .decode(MAX_CALLS, format!("{text:<SLOT$}").as_bytes())
        .unwrap();
    assert_eq!(call.nth, MAX_CALLS);
    assert_eq!(call.len, Some(usize::MAX));
    assert_eq!(call.test, Some(label));
    assert_eq!(call.binary, Some(binary));
    assert!(!wire::binary_name(&"x".repeat(256)));
}

#[test]
fn refuses_mismatched_configuration_and_does_not_record_environment_values() {
    let capture = Capture::new(ID, Some((1, Action::Fail))).unwrap();
    let mut command = child("pass");
    capture.configure(&mut command);
    command.env(POLICY, "unrelated environment value");
    check(command);
    assert!(capture.read().is_err());
    for file in ["policy", "starts", "finishes"] {
        let text = fs::read_to_string(capture.dir.path().join(file)).unwrap();
        assert!(!text.contains("unrelated environment value"));
    }
    let unrelated = tempfile::tempdir().unwrap();
    let file = unrelated.path().join("policy");
    fs::write(&file, "unrelated file").unwrap();
    let mut command = child("pass");
    command.env(DIRECTORY, unrelated.path()).env_remove(POLICY);
    check(command);
    assert_eq!(fs::read_to_string(file).unwrap(), "unrelated file");
}

#[test]
fn filters_ambiguous_thread_names_and_limits_the_label_to_128_bytes() {
    for name in [
        "main",
        "worker",
        "tokio-runtime-worker",
        "a::",
        "::a",
        "a::2b",
        "a::_",
        "a::a\nb",
        "a::b/1",
        "a::b c",
        "a::한글",
        &format!("a::{}", "b".repeat(126)),
    ] {
        assert!(!wire::test_path(name));
    }
    assert!(wire::test_path(&format!("a::{}", "b".repeat(125))));
    let capture = Capture::new(ID, None).unwrap();
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", &child_name(), "--ignored"])
        .env("VERIFICABLE_EVENT_CASE", "pass");
    capture.configure(&mut command);
    check(command);
    assert_eq!(capture.read().unwrap()[0].test, None);
}

#[test]
fn top_level_candidates_follow_the_same_identifier_and_record_limits() {
    for name in ["alpha", "_beta2", &"a".repeat(128), "nested::name"] {
        assert!(wire::test_label(name));
    }
    for name in [
        "",
        "_",
        "2alpha",
        "a b",
        "a\nb",
        "a::",
        "한글",
        "tokio-runtime-worker",
        &"a".repeat(129),
    ] {
        assert!(!wire::test_label(name));
    }
}

#[test]
fn enforces_a_hard_limit_instead_of_returning_a_successful_prefix() {
    let capture = Capture::new(ID, Some((MAX_CALLS, Action::Fail))).unwrap();
    run(&capture, "limit");
    let calls = capture.read().unwrap();
    assert_eq!(calls.len(), MAX_CALLS);
    assert_eq!(calls.last().unwrap().outcome, "injected");
    run(&capture, "pass");
    assert!(capture.read().unwrap_err().contains(wire::LIMIT));
    for file in ["starts", "finishes"] {
        let size = fs::metadata(capture.dir.path().join(file)).unwrap().len();
        assert_eq!(size, (MAX_CALLS * SLOT) as u64);
    }
}
