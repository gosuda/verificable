//! The generator decides what a passing test means, so check it directly.
use super::{
    Edition, analyze,
    harness::{
        choices::{self, Hints, Order, Shape, Source},
        rt::Arb,
    },
    program::{self, Flavor},
};
#[cfg(unix)]
use super::{Kind, Method, MethodStatus};
use crate::{Error, Verifier};
use proptest::prelude::*;
use std::{
    collections::HashSet,
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicBool, AtomicI16, Ordering::SeqCst},
    },
    time::Instant,
};

/// Calls that never wait still get a turn each, and one number stands for a
/// late switch.
#[test]
fn an_order_never_leaves_a_call_out() {
    let run = |choices: Vec<u64>, steps: usize| {
        let mut source = Source::replay(choices);
        let mut order = Order::new(&mut source);
        let mut current = None;
        let mut calls = Vec::new();
        for _ in 0..steps {
            let others: Vec<_> = (1..=3).filter(|id| Some(*id) != current).collect();
            let next = order.next(&mut source, current, &others);
            current = Some(next);
            calls.push(next);
        }
        (calls, source)
    };
    let count = |calls: &[usize], id| calls.iter().filter(|call| **call == id).count();
    // No recorded choice is left.
    let (calls, source) = run(vec![], 9_000);
    assert!((1..=3).all(|id| count(&calls, id) > 2_000), "{calls:?}");
    assert!(!source.expanded);
    // The third call starts, and the first one continues after 2,500 steps.
    let (calls, _) = run(vec![0, 2, 2_500, 0], 2_600);
    assert_eq!((count(&calls, 3), count(&calls, 1)), (2_500, 100));

    let mut rng = choices::Rng::new(1);
    for few in [false, true] {
        for _ in 0..50 {
            let number = choices::order(&mut rng, 5_000, few);
            let (calls, source) = run(vec![number], 30_000);
            assert!((1..=3).all(|id| count(&calls, id) > 0), "{number}");
            // Its own choices repeat it, and there are not many of them.
            let choices = source.choices();
            assert!(
                source.expanded && choices.len() < 4_000,
                "{}",
                choices.len()
            );
            assert_eq!(run(choices, 30_000).0, calls);
        }
    }
}

const HINTS: Hints = Hints {
    numbers: &[0, 16, 1000, u64::MAX],
    texts: &["ok", "a b"],
};

#[test]
fn a_small_first_choice_visits_every_value_before_repeating() {
    let mut deck = choices::Deck::default();
    let mut rng = choices::Rng::new(42);
    for max in [0, 1, 9998, u64::from(u16::MAX)] {
        let mut seen = HashSet::new();
        for n in 0..=max {
            let edge = match n {
                0 => Some(0),
                1 => Some(max),
                _ => None,
            };
            let picked = deck.pick(max, edge, |n| rng.up_to(n));
            assert!(picked <= max && seen.insert(picked));
        }
    }
    for _ in 0..2 {
        assert_eq!(deck.pick(7, Some(7), |_| unreachable!()), 7);
    }
    assert_eq!(deck.pick(u64::MAX, None, |n| n), u64::MAX);
}

fn show<T: Arb>(source: &mut Source) -> String {
    T::arb(source).show()
}

#[test]
fn new_draws_have_one_spelling_but_both_old_spellings_replay() {
    let mut spellings = std::collections::HashMap::new();
    for seed in 0..10_000 {
        let mut source = Source::random(seed, HINTS);
        let c = char::arb(&mut source);
        let choice = source.choices()[0];
        assert_eq!(*spellings.entry(c).or_insert(choice), choice);
    }
    for n in [0, 95 + u64::from(b'a')] {
        assert_eq!(char::arb(&mut Source::replay(vec![n])), 'a');
    }
    for n in [0, 1 << 20] {
        assert_eq!(f64::arb(&mut Source::replay(vec![n])).to_bits(), 0);
    }
    let minus_zero = (1 << 20) + (-0.0f64).to_bits();
    assert!(f64::arb(&mut Source::replay(vec![minus_zero])).is_sign_negative());
}

/// Any random value must come back from its own choices, or a replay token
/// would show another input than the one that failed.
fn round_trip<T: Arb>(seed: u64) -> Result<String, TestCaseError> {
    let mut random = Source::random(seed, HINTS);
    let value = show::<T>(&mut random);
    let choices = random.choices();
    let mut replay = Source::replay(choices.clone());
    prop_assert_eq!(&show::<T>(&mut replay), &value);
    prop_assert_eq!(replay.choices(), choices.clone());
    let copy = T::arb(&mut Source::replay(choices.clone())).copy();
    prop_assert_eq!(copy.map(|mut copy| copy.show()), Some(value.clone()));
    let mut resumed = Source::resume(choices.clone(), seed ^ 1, HINTS);
    prop_assert_eq!(&show::<T>(&mut resumed), &value);
    prop_assert_eq!(resumed.choices(), choices);
    Ok(value)
}

proptest! {
    #[test]
    fn every_type_replays(seed: u64) {
        round_trip::<(u8, u16, u32, u64)>(seed)?;
        round_trip::<(i8, i16, i32, i64)>(seed)?;
        round_trip::<(usize, isize, u128, i128)>(seed)?;
        round_trip::<(bool, char, (), String)>(seed)?;
        round_trip::<(f32, f64)>(seed)?;
        round_trip::<Vec<Option<(u8, String)>>>(seed)?;
        round_trip::<Result<Box<i64>, [u8; 3]>>(seed)?;
        round_trip::<(std::cell::Cell<u8>, std::cell::RefCell<Vec<i8>>)>(seed)?;
        round_trip::<(Arc<Mutex<u8>>, RwLock<bool>, AtomicI16, AtomicBool)>(seed)?;
        round_trip::<(Condvar, Mutex<u8>)>(seed)?;
    }

    #[test]
    fn tokens_round_trip(choices: Vec<u64>) {
        prop_assert_eq!(choices::decode(&choices::encode(&choices)), Some(choices));
    }

    #[test]
    fn long_tokens_repeat_and_shrink(
        start in prop::collection::vec(0..3u64, 0..5),
        unit in prop::collection::vec(0..300u64, 1..5),
        count in 16..200usize,
        end in prop::collection::vec(0..3u64, 0..5),
    ) {
        let choices = [start, unit.repeat(count), end].concat();
        let token = choices::encode(&choices);
        prop_assert!(token.len() < 60, "{}", token);
        prop_assert_eq!(choices::decode(&token), Some(choices.clone()));
        for variant in choices::simpler(&choices) {
            prop_assert!((variant.len(), &variant) < (choices.len(), &choices));
        }
    }

    #[test]
    fn arbitrary_tokens_never_panic(text in "(v1-)?[0-9a-fgx_+é]{0,24}") {
        if let Some(choices) = choices::decode(&text) {
            // Leading zero groups are accepted, so compare the choices.
            prop_assert_eq!(choices::decode(&choices::encode(&choices)), Some(choices));
        }
    }

    #[test]
    fn arbitrary_choices_build_a_value(choices: Vec<u64>) {
        let mut source = Source::replay(choices);
        let value = show::<Vec<(char, i16, Option<f64>)>>(&mut source);
        let mut again = Source::replay(source.choices());
        prop_assert_eq!(show::<Vec<(char, i16, Option<f64>)>>(&mut again), value);
    }

    #[test]
    fn simpler_variants_are_strictly_simpler(choices in prop::collection::vec(any::<u64>(), 0..12)) {
        let size = |c: &[u64]| (c.len(), c.to_vec());
        for variant in choices::simpler(&choices) {
            let shorter = variant.len() < choices.len();
            let smaller = variant.iter().zip(&choices).all(|(a, b)| a <= b);
            prop_assert!(shorter || smaller && size(&variant) < size(&choices));
        }
    }

    #[test]
    fn a_single_bound_shrinks_to_the_bound(bound: u32, seed: u64) {
        let fails = |c: &[u64]| u32::arb(&mut Source::replay(c.to_vec())) >= bound;
        let start = vec![u64::from(bound) + (seed % (u64::from(u32::MAX - bound) + 1))];
        prop_assert_eq!(choices::shrink(start, usize::MAX, 20_000, fails), (vec![u64::from(bound)], true));
    }

    #[test]
    fn draws_stay_in_range(seed: u64, max: u64) {
        let mut source = Source::random(seed, HINTS);
        for shape in [Shape::Independent, Shape::Ascending(3), Shape::Runs(None)] {
            source.shape = shape;
            for _ in 0..20 {
                prop_assert!(source.number(max) <= max);
            }
        }
    }
}

/// `ensures` compares a copy with what the function left behind.
#[test]
fn a_copy_keeps_its_value_and_a_held_lock_has_none() {
    let shared = Arc::new((Mutex::new(vec![1]), RwLock::new(AtomicI16::new(2))));
    let copy = shared.copy().unwrap();
    shared.0.lock().unwrap().push(3);
    shared.1.read().unwrap().store(4, SeqCst);
    assert_eq!(*copy.0.lock().unwrap(), [1]);
    assert_eq!(copy.1.read().unwrap().load(SeqCst), 2);
    assert_eq!(shared.1.read().unwrap().load(SeqCst), 4);

    let read = shared.1.read().unwrap();
    assert!(shared.copy().is_some());
    drop(read);
    let write = shared.1.write().unwrap();
    assert!(shared.copy().is_none());
    drop(write);
    let _held = shared.0.lock().unwrap();
    assert!(shared.copy().is_none() && Some(shared.clone()).copy().is_none());
}

#[test]
fn a_vector_shrinks_to_the_failing_element() {
    let build = |c: &[u64]| Vec::<u8>::arb(&mut Source::replay(c.to_vec()));
    let mut found = 0;
    for seed in 0..200 {
        let mut source = Source::random(seed, HINTS);
        let value = Vec::<u8>::arb(&mut source);
        if value.iter().any(|b| *b >= 100) {
            let fails = |c: &[u64]| build(c).iter().any(|b| *b >= 100);
            let (choices, done) = choices::shrink(source.choices(), usize::MAX, 20_000, fails);
            assert!(done);
            assert_eq!(build(&choices), [100]);
            found += 1;
        }
    }
    assert!(found > 50, "only {found} of 200 inputs had a large element");
}

#[test]
fn shrinking_stops_at_the_attempt_limit() {
    let (choices, done) = choices::shrink(vec![1000], usize::MAX, 3, |c| c.first() > Some(&10));
    assert!(!done && choices[0] < 1000);
}

fn all<T: Arb>(limit: usize) -> Option<HashSet<String>> {
    let all = choices::enumerate(&[], limit, |s| drop(T::arb(s)))?;
    assert!(all.complete);
    let count = all.inputs.len();
    let values: HashSet<_> = all
        .inputs
        .into_iter()
        .map(|c| show::<T>(&mut Source::replay(c.choices)))
        .collect();
    assert_eq!(values.len(), count, "an input was counted twice");
    Some(values)
}

#[test]
fn enumeration_covers_small_types_completely() {
    let expected = |range: std::ops::RangeInclusive<i32>| range.map(|n| n.to_string()).collect();
    assert_eq!(all::<u8>(1000), Some(expected(0..=255)));
    assert_eq!(all::<i8>(1000), Some(expected(-128..=127)));
    assert_eq!(all::<i16>(70_000), Some(expected(-32768..=32767)));
    assert_eq!(all::<(bool, Option<bool>)>(6).unwrap().len(), 6);
    assert_eq!(all::<(bool, Option<bool>)>(5), None);
    assert_eq!(all::<()>(1).unwrap().len(), 1);
    assert_eq!(all::<Vec<u8>>(10_000), None);
}

#[test]
fn one_recording_per_call_covers_the_same_values_sharing_and_clones() {
    use super::harness::rt::{keep, object_value, select_object};

    // Two interleaved groups, with variable-size values and caller clones.
    let build = |s: &mut Source| {
        object_value::<bool>(s, 0);
        object_value::<Option<bool>>(s, 1);
        object_value::<bool>(s, 2);
        object_value::<Option<bool>>(s, 3);
        object_value::<bool>(s, 4);
        select_object(s, &[0, 2, 4]);
        select_object(s, &[1, 3]);
        select_object(s, &[2, 0, 4]);
        select_object(s, &[3, 1]);
        select_object(s, &[4, 0, 2]);
        keep(s, 1);
        keep(s, 3);
    };
    let all = choices::enumerate(&[], 65_536, build).unwrap();
    let mut expected: HashSet<_> = all.inputs.into_iter().map(|c| c.key.unwrap()).collect();
    let count = (2 + 3 * 4 + 8) * (6 + 36);
    assert_eq!(expected.len(), count);
    assert!(choices::enumerate(&[], count - 1, build).is_none());
    let smaller = choices::enumerate(&[], count, build).unwrap();
    assert_eq!(smaller.inputs.len(), count);
    for input in smaller.inputs {
        let mut s = Source::replay(input.choices);
        build(&mut s);
        assert!(expected.remove(&s.candidate().key.unwrap()));
    }
    assert!(expected.is_empty());
}

#[test]
fn constant_tags_have_a_separate_storage_limit() {
    let enumerate = |tags| {
        choices::enumerate(&[0], 2, |s| {
            s.number(2); // Fixed method.
            for _ in 0..tags {
                s.number(0);
            }
            s.number(1);
        })
    };
    let all = enumerate(16).unwrap();
    assert_eq!(all.inputs.len(), 2);
    assert_eq!(all.inputs[1].choices, [vec![0; 17], vec![1]].concat());
    assert!(enumerate(17).is_none());
}

/// Loops often fail only at a bound, on sorted data or on a long run.
#[test]
fn generation_reaches_the_inputs_that_loops_depend_on() {
    let inputs: Vec<Vec<u8>> = (0..1000)
        .map(|seed| Vec::arb(&mut Source::random(seed, HINTS)))
        .collect();
    let count = |test: &dyn Fn(&[u8]) -> bool| inputs.iter().filter(|v| test(v)).count();
    let sorted = |v: &[u8]| v.len() >= 5 && v.windows(2).all(|w| w[0] <= w[1]);
    let run = |v: &[u8]| v.windows(17).any(|w| w.iter().all(|b| *b == w[0]));
    assert!(count(&|v| v.is_empty()) >= 20);
    assert!(count(&|v| v.len() == 16 || v.len() == 17) >= 20);
    assert!(count(&sorted) >= 50);
    assert!(count(&run) >= 5);
    assert!(count(&|v| v.contains(&255)) >= 50);
}

/// If the analysis overlooks one of these, the program must not build.
#[test]
fn the_compiler_refuses_what_the_analysis_must_not_allow() {
    let build = |flavor, signature: &str, codes: &[(&str, &str)]| {
        let source = format!("{signature} {{ here(); }}\nfn here() {{}}\n");
        let file = analyze::analyze(&source).unwrap();
        let functions: Vec<_> = file.functions.iter().take(1).collect();
        let result = Verifier::default().workspace(Instant::now(), |runner| {
            for (code, expected) in codes {
                let mut program =
                    program::generate(&source, &file, &functions, flavor, Edition::default())?;
                assert!(program.files[0].1.contains("here(); }"));
                program.files[0].1 = program.files[0]
                    .1
                    .replace("here(); }", &format!("{code} }}"));
                program.prepare(runner)?.unwrap();
                match program.compile(runner) {
                    Ok(_) => assert_eq!(*expected, "", "{code} was built"),
                    Err(Error::Tool { diagnostic, .. }) => {
                        assert!(diagnostic.contains(expected), "{code}: {diagnostic}");
                        assert_ne!(*expected, "", "{code}: {diagnostic}");
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        });
        result.unwrap();
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let codes = [
                ("std::thread::yield_now(); std::process::id();", ""),
                ("std::thread::spawn(|| {});", "`spawn`"),
                ("core::thread::spawn(|| {});", "`spawn`"),
                ("std::fs::read(\"a\");", "`read`"),
                ("std::net::TcpStream::connect(\"a\");", "TcpStream"),
                ("std::process::Command::new(\"a\");", "Command"),
                ("std::os::fd::RawFd::default();", "`fd`"),
                (
                    "macro_rules! m { () => { unsafe { std::hint::unreachable_unchecked() } } } m!();",
                    "usage of an `unsafe` block",
                ),
                (
                    "impl Hidden { unsafe fn f() {} } struct Hidden;",
                    "implementation of an `unsafe` method",
                ),
                (
                    "#[allow(unsafe_code)] unsafe { std::hint::unreachable_unchecked() }",
                    "allow(unsafe_code) incompatible with previous forbid",
                ),
            ];
            build(Flavor::Direct, "pub fn f(x: u8)", &codes);
        });
        scope.spawn(|| {
            let codes = [
                (
                    "std::sync::Mutex::new(1); tokio::task::yield_now().await;",
                    "",
                ),
                ("std::sync::Barrier::new(1);", "Barrier"),
                ("core::sync::Barrier::new(1);", "Barrier"),
                ("std::sync::OnceLock::<u8>::new();", "OnceLock"),
                ("std::thread::yield_now();", "`yield_now`"),
                ("tokio::spawn(async {});", "`spawn`"),
                ("std::fs::read(\"a\");", "`read`"),
                (
                    "unsafe { std::hint::unreachable_unchecked() }",
                    "usage of an `unsafe` block",
                ),
            ];
            let signature = "pub async fn f(x: &std::sync::atomic::AtomicU8)";
            build(Flavor::Plain, signature, &codes);
        });
    });
}

/// Check the actual crates visible to the subject, independently of the
/// source check that normally rejects these names.
#[test]
fn real_tokio_keeps_the_compiler_guards_on_the_subject() {
    let source = "pub async fn f() { tokio::spawn(async {}); }";
    let file = analyze::analyze(source).unwrap();
    let mut program = program::generate(
        source,
        &file,
        &[&file.functions[0]],
        Flavor::Tokio,
        Edition::default(),
    )
    .unwrap();
    program.files[0].1.push_str(
        r#"
fn forbidden() {
    tokio::task::spawn_blocking(|| {});
    tokio::runtime::Builder::new_current_thread();
    std::thread::spawn(|| {});
    std::fs::read("a");
    unsafe { std::hint::unreachable_unchecked() }
}
"#,
    );
    Verifier::default()
        .workspace(Instant::now(), |runner| {
            program.prepare(runner)?.unwrap();
            let Err(Error::Tool { diagnostic, .. }) = program.compile(runner) else {
                panic!("the isolated Tokio program should fail to compile")
            };
            for reason in [
                "`spawn_blocking`",
                "`runtime`",
                "`spawn`",
                "`read`",
                "usage of an `unsafe` block",
            ] {
                assert!(diagnostic.contains(reason), "{reason}: {diagnostic}");
            }
            Ok(())
        })
        .unwrap();
}

/// Run a shell script in place of the test program.
#[cfg(unix)]
fn explore(script: &str) -> super::run::Finding {
    use std::os::unix::fs::PermissionsExt;
    let result = Verifier::default().workspace(Instant::now(), |runner| {
        std::fs::create_dir(runner.dir.join("run"))?;
        let program = runner.dir.join("program");
        std::fs::write(&program, format!("#!/bin/sh\n{script}"))?;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
        let executable = super::run::Executable {
            runner,
            dir: runner.dir.into(),
            program,
            overlapping: false,
            seed: 0,
            lines: 1,
            coverage: None,
            miri: Default::default(),
        };
        Ok(executable.explore(Method::Pbt, 0, 1000))
    });
    result.unwrap()
}

/// A program can report its results and die afterwards, for example when a
/// thread drops its values or when Miri still finds something.
#[cfg(unix)]
#[test]
fn a_program_that_dies_after_its_last_event_did_not_pass() {
    for (ending, status, kind) in [
        ("exit 0", MethodStatus::Passed, None),
        ("exit 1", MethodStatus::Failed, Some(Kind::Crashed)),
        ("kill -s ABRT $$", MethodStatus::Failed, Some(Kind::Crashed)),
    ] {
        let finding = explore(&format!(
            r#"
printf '%s\n' '{{"event":"case","replay":"v1-","inputs":0,"filtered":0}}' >> "$2"
printf '%s\n' '{{"event":"done","inputs":1,"filtered":0,"exhaustive":true}}' >> "$2"
{ending}
"#
        ));
        assert_eq!(finding.run.status, status, "{ending}");
        assert_eq!(finding.run.inputs, 1, "{ending}");
        assert_eq!(finding.failure.as_ref().map(|f| f.kind), kind, "{ending}");
        if let Some(failure) = finding.failure {
            assert!(
                failure
                    .message
                    .contains("after the last input had finished")
            );
            assert!(failure.reproduced && !failure.shrunk);
        }
    }
}

/// An earlier input in the same process can be the reason for a failure. The
/// printed command would then pass.
#[cfg(unix)]
#[test]
fn a_failure_is_only_reproduced_if_a_new_process_repeats_it() {
    let case = r#"{"event":"case","replay":"v1-","inputs":0,"filtered":0}"#;
    let done = r#"{"event":"done","inputs":1,"filtered":0,"exhaustive":false}"#;
    let survived = r#"{"event":"survived"}"#;
    let fail = r#"{"event":"fail","replay":"v1-","kind":"function_panicked","message":"m","input":{},"order":[],"shrunk":true,"reproduced":true,"inputs":1,"filtered":0}"#;
    let different_kind = fail.replace("function_panicked", "ensures_violated");
    let different_input = fail.replace("v1-", "v1-01");
    let unconfirmed = fail.replace("true", "false");
    let unavailable = r#"{"event":"unavailable","reason":"runtime setup failed"}"#;
    for (first, second, reproduced) in [
        (fail, fail, true),
        (fail, done, false),
        (fail, &different_kind, false),
        (fail, &different_input, false),
        (fail, &unconfirmed, false),
        (fail, unavailable, false),
        (fail, "dies", false),
        ("dies", fail, false),
        ("dies", "dies", true),
        ("dies", done, false),
    ] {
        let print = |event: &str| match event {
            "dies" => "exit 1".into(),
            event => format!("printf '%s\\n' '{event}' >> \"$2\""),
        };
        let finding = explore(&format!(
            "{}\ncase $4 in\nexplore) {} ;;\nrun) {} ;;\n*) {} ;;\nesac\n",
            print(case),
            print(first),
            print(second),
            print(survived),
        ));
        assert_eq!(finding.run.status, MethodStatus::Failed, "{first} {second}");
        let failure = finding.failure.unwrap();
        assert_eq!(failure.reproduced, reproduced, "{first} {second}");
    }
}
