use super::*;
use crate::testing::{
    cases::Config,
    schedule::{Limits, Model},
};

// Only an interior choice fails. With no systematic prefix the first two
// (round-robin) samples cannot expose it, so replay must retain a path seed.
struct Choice {
    value: u8,
    last: u8,
    done: bool,
}

impl Model for Choice {
    type Id = u8;
    type Failure = u8;

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        (!self.done).then(|| vec![1, 2, self.last])
    }

    fn step(&mut self, id: u8) -> Result<(), u8> {
        self.done = true;
        if self.value > 0 && id == 2 {
            Err(self.value)
        } else {
            Ok(())
        }
    }
}

fn start(&value: &u8) -> Choice {
    Choice {
        value,
        last: 3,
        done: false,
    }
}

fn observe(c: &Choice) -> bool {
    c.done
}

fn context() -> Context<'static> {
    Context {
        package: "sample",
        root: Path::new("."),
        name: "interior",
        engine: "model",
        seed: Some(u64::MAX),
        count: None,
        replay: None,
        edition: None,
    }
}

#[test]
fn an_interrupted_seeded_order_started_but_did_not_finish() {
    // Both round robins finish in one step. The first seeded path chooses
    // the middle worker, which still needs a second step.
    struct Middle(bool);
    impl Model for Middle {
        type Id = u8;
        type Failure = ();
        fn runnable(&self) -> Option<Vec<u8>> {
            self.0.then(|| vec![0, 1, 2])
        }
        fn step(&mut self, id: u8) -> Result<(), ()> {
            self.0 = id == 1;
            Ok(())
        }
    }
    let ctx = Context {
        seed: Some(2),
        ..context()
    };
    let cases = Cases::fixed([(), ()]).with(Config {
        limits: Limits {
            paths: 0,
            samples: 8,
            steps: 1,
        },
        ..Config::default()
    });
    let event = model(&ctx, cases, |_| Middle(true), |m| m.0).unwrap();
    assert_eq!(event["status"], "interrupted");
    assert_eq!(event["interruption"], "StepLimit");
    assert_eq!(event["inputs"], 1);
    assert_eq!(event["paths"], 3);
    assert_eq!(event["samples"], 2);
    assert_eq!(event["seeded_starts"], 1);
    assert_eq!(event["seeded_samples"], 0);
}

#[test]
fn thread_counts_stop_at_the_first_failing_input() {
    use crate::testing::threads::{Input, tests::MUTEX};
    let ctx = Context {
        engine: "threads",
        edition: Some(Edition::default()),
        ..context()
    };
    let cases = Cases::fixed([0, 1, 2]).with(Config {
        limits: Limits {
            paths: 0,
            samples: 5,
            steps: 2,
        },
        ..Config::default()
    });
    let event = threads(
        &ctx,
        cases,
        MUTEX,
        |&initial| Input {
            initial,
            amounts: vec![1; 2],
        },
        |input, _| {
            if input.initial == 1 {
                Err("stop".into())
            } else {
                Ok(())
            }
        },
    )
    .unwrap();
    assert_eq!(event["status"], "failed");
    assert_eq!(event["inputs"], 2);
    assert_eq!(event["paths"], 10);
    assert_eq!(event["samples"], 10);
    assert_eq!(event["seeded_samples"], 6);
    assert_eq!(event["seeded_starts"], 6);
}

#[test]
fn wide_inputs_keep_their_digits_and_their_encoding_is_checked() {
    fn failure<C: Clone + Eq + Serialize + DeserializeOwned>(input: C) -> (Replay, Value) {
        let mut event = model(&context(), Cases::fixed([input]), |_| start(&1), observe).unwrap();
        let bad = event["failure"].take();
        let record = Replay::decode(bad["replay"].as_str().unwrap()).unwrap();
        assert!(record.matches(&bad));
        (record, bad)
    }

    let input = ([u128::MAX, u128::MAX - 1], [i128::MIN, i128::MIN + 1]);
    let (record, mut bad) = failure(input);
    let text = serde_json::to_string(&input).unwrap();
    assert_eq!(bad["input"], text);
    assert_eq!(bad["input_encoding"], "json-text");
    bad["input"] = json!(text.replace(&u128::MAX.to_string(), &(u128::MAX - 1).to_string()));
    assert!(!record.matches(&bad));
    bad["input"] = json!(text);
    bad.as_object_mut().unwrap().remove("input_encoding");
    assert!(!record.matches(&bad));

    for input in [json!(text), json!([i64::MIN, u64::MAX, 0.5])] {
        let (record, mut bad) = failure(input.clone());
        assert_eq!(bad["input"], input);
        assert!(bad.get("input_encoding").is_none());
        bad["input_encoding"] = json!("json-text");
        assert!(!record.matches(&bad));
    }
}

#[test]
fn replay_consumes_one_saved_input_without_generating_or_resampling() {
    let mut ctx = context();
    let cases = Cases::fixed([0, 9]).with(Config {
        limits: Limits {
            paths: 0,
            samples: 32,
            steps: 1,
        },
        ..Config::default()
    });
    let event = model(&ctx, cases, start, observe).unwrap();
    assert_eq!(event["samples"], 64);
    assert_eq!(event["seeded_samples"], 60);
    assert_eq!(event["seeded_starts"], 60);
    let bad = &event["failure"];
    let token = bad["replay"].as_str().unwrap();
    let record = Replay::decode(token).unwrap();
    assert_eq!(record.seed, u64::MAX);
    assert_eq!(record.schedule_seed, 0);
    assert!(record.path_seed.is_some());
    assert!(record.matches(bad));
    for key in [
        "schedule_seed",
        "path_seed",
        "input",
        "trace",
        "states",
        "reason",
    ] {
        let mut edited = bad.clone();
        edited[key] = Value::Null;
        assert!(!record.matches(&edited));
    }

    ctx.seed = None;
    ctx.replay = Some(record);
    let generated = || Cases::generate(|_| panic!("replay drew a new input"));
    let again = model(&ctx, generated(), start, observe).unwrap();
    assert_eq!(again["seed"], u64::MAX);
    assert_eq!(again["inputs"], 1);
    assert_eq!(again["paths"], 1);
    assert_eq!(again["samples"], 0);
    assert_eq!(again["seeded_samples"], 0);
    assert_eq!(again["seeded_starts"], 0);
    assert_eq!(again["failure"]["path_seed"], bad["path_seed"]);
    assert_eq!(again["failure"]["replay"], token);
    assert_eq!(again["failure"]["reproduced"], true);

    for changed in [
        model(&ctx, Cases::fixed([8]), start, observe),
        model(&ctx, generated().requires(|&v| v < 9), start, observe),
        model(&ctx, generated(), start, |c| !c.done),
        model(
            &ctx,
            generated(),
            |n| Choice {
                last: 4,
                ..start(n)
            },
            observe,
        ),
        model(&ctx, generated(), |_| start(&8), observe),
    ] {
        assert!(matches!(changed, Err(Error::Input(_))));
    }
}

#[test]
fn object_order_does_not_change_inputs_or_tokens() {
    use std::collections::HashMap;

    let sample = || {
        vec![HashMap::from([
            ("z".to_owned(), (u128::MAX, i128::MIN)),
            ("a".to_owned(), (u128::MAX - 1, i128::MIN + 1)),
            ("x\"{}[]".to_owned(), (1, -1)),
        ])]
    };
    let run = |ctx: &Context<'_>| {
        model(
            ctx,
            Cases::fixed([sample()]),
            |v| start(&u8::from(v[0]["z"].0 > v[0]["a"].0)),
            observe,
        )
        .unwrap()
    };
    let mut ctx = context();
    let first = run(&ctx);
    let failure = &first["failure"];
    let token = failure["replay"].as_str().unwrap();
    assert_eq!(failure["input_encoding"], "json-text");
    let sorted = sample()[0]
        .clone()
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(failure["input"], serde_json::to_string(&[sorted]).unwrap());
    for _ in 0..16 {
        assert_eq!(run(&ctx)["failure"], *failure);
    }
    ctx.replay = Some(Replay::decode(token).unwrap());
    assert_eq!(run(&ctx)["failure"]["replay"], token);
}

#[test]
fn an_old_token_keeps_its_unsorted_object_on_replay() {
    use crate::dependencies::sha256;
    use std::collections::BTreeMap;
    // Build the v0.3.0 wire format independently of the current encoder.
    let digest =
        sha256(br#"["[Decision { runnable: [1, 2, 3], chosen: 2 }]","[false, false, true]","9"]"#);
    let bytes = serde_json::to_vec(&(
        "sample",
        "interior",
        "model",
        u64::MAX,
        u64::MAX,
        None::<u64>,
        r#"{"z":9,"a":1}"#,
        "v1-01",
        digest,
    ))
    .unwrap();
    let token = format!(
        "dst1-{}-{}",
        sha256(&bytes),
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    );
    let mut ctx = context();
    ctx.replay = Some(Replay::decode(&token).unwrap());
    let value = BTreeMap::from([("a".to_owned(), 1u8), ("z".to_owned(), 9)]);
    let again = model(&ctx, Cases::fixed([value]), |v| start(&v["z"]), observe).unwrap();
    assert_eq!(again["failure"]["replay"], token);
    assert_eq!(again["failure"]["reproduced"], true);
}

#[test]
fn large_details_keep_the_full_replay_check() {
    let mut ctx = context();
    let run = |ctx: &Context<'_>, middle| {
        model(ctx, Cases::fixed([9u8]), start, |c| {
            ("α\n".repeat(300_000), middle, "β\"".repeat(300_000), c.done)
        })
    };
    let event = run(&ctx, 1).unwrap();
    let bad = &event["failure"];
    assert_eq!(event["status"], "failed");
    assert_eq!(event["failures"], 1);
    assert!(serde_json::to_vec(&event).unwrap().len() < 256 * 1024);
    assert_eq!(bad["details_truncated"], true);
    let token = bad["replay"].as_str().unwrap();
    let record = Replay::decode(token).unwrap();
    assert!(record.matches(bad));
    for key in [
        "trace",
        "states",
        "reason",
        "summary_digest",
        "details_truncated",
    ] {
        let mut edited = bad.clone();
        edited[key] = json!("changed");
        assert!(!record.matches(&edited));
    }
    ctx.replay = Some(record);
    let again = run(&ctx, 1).unwrap();
    assert_eq!(again["failure"]["reproduced"], true);
    assert_eq!(again["failure"]["replay"], token);
    assert!(matches!(run(&ctx, 2), Err(Error::Input(_))));
}

#[test]
fn large_repeated_inputs_replay_on_both_sides_of_the_command_limit() {
    for (n, prefix) in [(296, "dst1-"), (297, "dst2-")] {
        let mut ctx = Context {
            package: "p",
            name: "test",
            seed: Some(0),
            ..context()
        };
        let input = vec![u128::MAX; n];
        let run = |ctx: &Context<'_>| {
            model(ctx, Cases::fixed([input.clone()]), |_| start(&9), observe).unwrap()
        };
        let event = run(&ctx);
        let bad = &event["failure"];
        assert_eq!(event["failures"], 1);
        assert_eq!(bad["input"], serde_json::to_string(&input).unwrap());
        let token = bad["replay"].as_str().unwrap();
        assert!(token.starts_with(prefix));
        assert!(token.len() <= 24_000);
        assert_eq!(bad["replay_available"], true);
        ctx.replay = Some(Replay::decode(token).unwrap());
        let again = run(&ctx);
        assert_eq!(again["failure"]["reproduced"], true);
        assert_eq!(again["failure"]["replay"], token);
    }
}

fn incompressible_input() -> String {
    (0u32..1024)
        .map(|n| crate::dependencies::sha256(&n.to_le_bytes()))
        .collect()
}

#[test]
fn no_command_still_reports_the_concrete_input_and_schedule() {
    let input = incompressible_input();
    let event = model(
        &context(),
        Cases::fixed([String::new(), input.clone()]),
        |s| start(&u8::from(!s.is_empty())),
        observe,
    )
    .unwrap();
    assert_eq!(event["status"], "failed");
    assert_eq!(event["inputs"], 2);
    assert_eq!(event["paths"], 6);
    assert_eq!(event["failures"], 1);
    assert_eq!(event["seed"], u64::MAX);
    let bad = &event["failure"];
    assert_eq!(bad["schedule_seed"], 0);
    assert_eq!(bad["input"], input);
    assert_eq!(bad["choices"], "v1-01");
    assert_eq!(bad["reason"], "1");
    assert_eq!(bad.get("replay"), Some(&Value::Null));
    assert_eq!(bad["replay_available"], false);
    assert_eq!(bad["reproduced"], false);
    let valid = |bad: &Value| {
        Replay::matches_unavailable("sample", "interior", "model", u64::MAX, bad, None)
    };
    assert!(valid(bad));
    for key in [
        "replay",
        "replay_available",
        "input",
        "choices",
        "schedule_seed",
        "path_seed",
        "trace",
        "reason",
        "record_digest",
        "reproduced",
    ] {
        let mut edited = bad.clone();
        edited.as_object_mut().unwrap().remove(key);
        assert!(!valid(&edited), "missing {key}");
    }
    let mut edited = bad.clone();
    edited["choices"] = json!("v1-00");
    assert!(!valid(&edited));
}

#[test]
fn oversized_fixed_input_keeps_a_checked_failure_with_explicit_omissions() {
    let value = "雪".repeat(1_500_000);
    let expected = crate::dependencies::sha256(serde_json::to_string(&value).unwrap().as_bytes());
    let event = model(&context(), Cases::fixed([value]), |_| start(&9), observe).unwrap();
    assert_eq!(event["status"], "failed");
    assert_eq!(event["inputs"], 1);
    assert_eq!(event["paths"], 3);
    assert_eq!(event["failures"], 1);
    let bad = &event["failure"];
    assert_eq!(bad["input_encoding"], "json-prefix");
    assert_eq!(bad["input_bytes"], 4_500_002);
    assert_eq!(bad["input_digest"], expected);
    assert_eq!(bad["input_truncated"], true);
    assert_eq!(bad["schedule_seed"], u64::MAX);
    assert_eq!(bad["choices"], "v1-01");
    assert_eq!(bad["replay_available"], false);
    assert_eq!(bad.get("replay"), Some(&Value::Null));
    assert!(serde_json::to_vec(&event).unwrap().len() < 64 * 1024);
    assert!(Replay::matches_unavailable(
        "sample",
        "interior",
        "model",
        u64::MAX,
        bad,
        None
    ));
}

#[test]
fn runtime_receipts_distinguish_a_changed_failure_from_a_changed_input() {
    let mut ctx = Context {
        engine: "tokio",
        ..context()
    };
    let record = |ctx: &Context<'_>, input: &str, why: &str| {
        replay::Failure::input_only(why).record(ctx, &input.to_owned(), 13)
    };
    let input = "a".repeat(16_000);
    let bad = record(&ctx, &input, "panic: one").unwrap();
    let token = bad["replay"].as_str().unwrap();
    assert!(token.starts_with("dst2-"));
    for key in ["trace", "states", "schedule_seed", "path_seed"] {
        assert_eq!(bad.get(key), Some(&Value::Null));
    }
    let original = Replay::decode(token).unwrap();
    assert!(original.matches(&bad));
    ctx.replay = Some(original);
    let same = record(&ctx, &input, "panic: one").unwrap();
    assert_eq!(same["replay"], token);
    assert_eq!(same["reproduced"], true);
    let different = record(&ctx, &input, "panic: two").unwrap();
    assert_eq!(different["reproduced"], false);
    let retry = Replay::decode(different["replay"].as_str().unwrap()).unwrap();
    assert!(retry.different_failure(ctx.replay.as_ref().unwrap()));
    assert!(matches!(
        record(&ctx, "other", "panic: one"),
        Err(Error::Input(_))
    ));
    ctx.replay = None;
    let huge = record(&ctx, &"b".repeat(600_000), "error: failed").unwrap();
    assert_eq!(huge["replay_available"], false);
    assert!(Replay::matches_unavailable(
        ctx.package,
        ctx.name,
        ctx.engine,
        13,
        &huge,
        None
    ));
}

#[test]
fn changed_retry_keeps_failure_even_if_the_new_digest_no_longer_fits() {
    // Compression ratios vary between encoders. Locate this encoder's
    // threshold and vary only the failure message at a fixed input size.
    let mut n = 13u64;
    let random: String = (0..24_000)
        .map(|_| {
            n = n.wrapping_mul(6364136223846793005).wrapping_add(1);
            char::from(b'a' + ((n >> 33) % 26) as u8)
        })
        .collect();
    let mut ctx = Context {
        engine: "tokio",
        ..context()
    };
    let record = |ctx: &Context<'_>, len: usize, id: usize| {
        replay::Failure::input_only(&format!("error: {id}"))
            .record(ctx, &random[..len].to_owned(), 13)
            .unwrap()
    };
    let mut lo = 12_000;
    let mut hi = random.len();
    while lo + 1 < hi {
        let mid = (hi + lo) / 2;
        if record(&ctx, mid, 0)["replay_available"] == true {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    for len in (lo - 4..=lo + 4).rev() {
        let mut original = None;
        let mut changed = None;
        for id in 0..12 {
            let bad = record(&ctx, len, id);
            if let Some(token) = bad["replay"].as_str() {
                original = Some(token.to_owned());
            } else {
                changed = Some(id);
            }
            if let (Some(token), Some(new)) = (&original, changed) {
                ctx.replay = Some(Replay::decode(token).unwrap());
                let retry = record(&ctx, len, new);
                assert_eq!(retry["replay_available"], false);
                assert_eq!(retry["reproduced"], false);
                assert_eq!(retry["reason"], format!("error: {new}"));
                let valid = |saved| {
                    Replay::matches_unavailable(
                        ctx.package,
                        ctx.name,
                        ctx.engine,
                        13,
                        &retry,
                        Some(saved),
                    )
                };
                assert!(valid(token));
                assert!(!valid("invalid"));
                let other = record(
                    &Context {
                        engine: "tokio",
                        ..context()
                    },
                    12_000,
                    0,
                );
                assert!(!valid(other["replay"].as_str().unwrap()));
                return;
            }
        }
    }
    panic!("expected a change in compressed size");
}

#[test]
fn busy_thread_trace_counts_both_paths_and_replays_only_the_lost_update() {
    use crate::testing::threads::Input;
    use std::cell::RefCell;

    let source = format!(
        r"
        use std::sync::atomic::{{AtomicU64, Ordering::SeqCst}};
        fn add(x: &AtomicU64, n: u64) -> bool {{
            let first = x.load(SeqCst);
            x.store(first + n, SeqCst);
            let second = x.load(SeqCst);
            x.store(second + n, SeqCst);
            let third = x.load(SeqCst);
            x.store(third + n, SeqCst);
            true
        }}
        fn main() {{
            let x = AtomicU64::new(0);
            std::thread::scope(|s| {{ {} }});
        }}
    ",
        "s.spawn(|| add(&x, 1));".repeat(32)
    );
    let seen = RefCell::new(Vec::new());
    let run = |ctx: &Context<'_>, case: Value| {
        let cases = Cases::fixed([case]).with(Config {
            limits: Limits {
                paths: 2,
                samples: 0,
                steps: 256,
            },
            ..Config::default()
        });
        threads(
            ctx,
            cases,
            &source,
            |case| Input {
                initial: 0,
                amounts: vec![
                    1;
                    case.as_u64().or_else(|| case["count"].as_u64()).unwrap() as usize
                ],
            },
            |_, path| {
                let total = path.states.last().unwrap().value;
                seen.borrow_mut().push(total);
                if total == 96 {
                    Ok(())
                } else {
                    Err(format!("lost update: {total}"))
                }
            },
        )
        .unwrap()
    };
    let mut ctx = Context {
        engine: "threads",
        edition: Some(Edition::default()),
        ..context()
    };
    let event = run(&ctx, json!(32));
    assert_eq!(seen.take(), [96, 95]);
    assert_eq!(event["status"], "failed");
    assert_eq!(event["inputs"], 1);
    assert_eq!(event["paths"], 2);
    assert_eq!(event["steps"], 384);
    assert_eq!(event["failures"], 1);
    let bad = &event["failure"];
    assert_eq!(bad["input"], 32);
    assert_eq!(bad["reason"], "lost update: 95");
    let token = bad["replay"].as_str().unwrap();
    assert!(token.starts_with("dst2-"));
    ctx.replay = Some(Replay::decode(token).unwrap());
    let again = run(&ctx, json!(32));
    assert_eq!(seen.take(), [95]);
    assert_eq!(again["paths"], 1);
    assert_eq!(again["steps"], 192);
    assert_eq!(again["failure"]["replay"], token);
    assert_eq!(again["failure"]["reproduced"], true);

    ctx.replay = None;
    let case = json!({"count": 32, "data": incompressible_input()});
    let without = run(&ctx, case.clone());
    assert_eq!(seen.take(), [96, 95]);
    for key in ["status", "inputs", "paths", "steps", "failures", "seed"] {
        assert_eq!(without[key], event[key]);
    }
    let bad = &without["failure"];
    assert_eq!(bad["input"], case);
    assert_eq!(bad["schedule_seed"], u64::MAX);
    assert_eq!(bad["reason"], "lost update: 95");
    assert_eq!(bad["replay_available"], false);
    let choices = bad["choices"].as_str().unwrap();
    assert_eq!(
        crate::testing::threads::decode_trace(choices)
            .unwrap()
            .len(),
        192
    );
}
