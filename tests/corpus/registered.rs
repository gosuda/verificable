//! Run the real registered test protocol in a fresh libtest process for
//! each replay. No global environment changes or repeated Cargo builds.
use super::*;
use std::env;
#[cfg(feature = "tokio")]
use verificable::testing::sim;
use verificable::testing::{cases::Cases, dst, schedule::Model, threads::Input};

fn property(n: u8, state: &str) -> Result<(), String> {
    match (n, state) {
        (9, "broken") => Err("wrong fee".into()),
        (9, "other") => Err("new failure".into()),
        _ => Ok(()),
    }
}

struct Charge<'a> {
    id: u8,
    amount: u8,
    state: &'a str,
    done: bool,
}

impl Model for Charge<'_> {
    type Id = u8;
    type Failure = String;

    fn runnable(&self) -> Option<Vec<u8>> {
        (!self.done).then(|| vec![self.id])
    }

    fn step(&mut self, _: u8) -> Result<(), String> {
        self.done = true;
        property(self.amount, self.state)
    }
}

fn single_call(state: &str) -> String {
    let body = match state {
        "return" | "check" => "n == 2 || a.load(SeqCst) == n",
        "load" => "a.load(SeqCst) == n",
        _ => "let v = 1 / (n - 2); v == a.load(SeqCst)",
    };
    format!(
        "use std::sync::atomic::{{AtomicU64, Ordering::SeqCst}};
         fn enough(a: &AtomicU64, n: u64) -> bool {{ {body} }}
         fn main() {{
             let a = AtomicU64::new(10);
             std::thread::scope(|s| {{ s.spawn(|| enough(&a, 2)); }});
         }}"
    )
}

fn child(fixture: &str, state: String) -> Result<(), String> {
    let (name, engine) = match fixture {
        "early" => ("early", "threads"),
        "ranks" => ("ranks", "model"),
        engine => ("payment", engine),
    };
    let inputs = if state == "missing" {
        vec![1]
    } else {
        vec![1, 9, 10]
    };
    let cases = Cases::fixed(inputs).seed(if state == "seed" { 43 } else { 42 });
    dst::run("shop", ".", name, engine, |ctx| match fixture {
        "early" => dst::threads(
            ctx,
            Cases::fixed([2u64]),
            &single_call(&state),
            |&amount| Input {
                initial: if state == "changed" { 11 } else { 10 },
                amounts: vec![amount],
            },
            |_, _| match state.as_str() {
                "check" => Err("failed property".into()),
                _ => Ok(()),
            },
        ),
        "ranks" => dst::model(
            ctx,
            Cases::fixed([9u8]).seed(42),
            |&amount| Charge {
                id: u8::from(state == "renumbered"),
                amount,
                state: if state == "other" { "other" } else { "broken" },
                done: false,
            },
            |model| model.done && state != "changed",
        ),
        "model" => dst::model(
            ctx,
            cases,
            |&amount| Charge {
                id: u8::from(state == "renumbered"),
                amount,
                state: &state,
                done: false,
            },
            |model| (model.done, state == "changed"),
        ),
        "threads" => dst::threads(
            ctx,
            cases,
            include_str!("../../examples/refund_schedule/mutex.rs"),
            |&amount| Input {
                initial: u64::from(amount),
                amounts: vec![if state == "changed" { 2 } else { 1 }, 1],
            },
            |input, _| property(input.initial as u8, &state),
        ),
        #[cfg(feature = "tokio")]
        "turmoil" => dst::turmoil(ctx, cases, |world, n| {
            let state = state.clone();
            world.client("check", async move { Ok(property(n, &state)?) });
        }),
        #[cfg(feature = "tokio")]
        "tokio" => dst::tokio(ctx, cases, |n| {
            let state = &state;
            async move {
                let value = dst::tokio::spawn(async move { n }).await.unwrap();
                property(value, state)
            }
        }),
        #[cfg(feature = "tokio")]
        "sim" => dst::sim(ctx, cases, move |n| {
            let state = state.clone();
            async move {
                if state != "short" {
                    sim::task::yield_now().await;
                }
                let branch = sim::select! {
                    _ = std::future::ready(()) => 0,
                    _ = std::future::ready(()) => 1,
                };
                sim::observe(if state == "changed" { "new" } else { "ready" });
                if state == "long" {
                    sim::task::yield_now().await;
                }
                if branch == 1 {
                    property(n, &state)?;
                }
                Ok(())
            }
        }),
        _ => panic!("unexpected engine"),
    })
}

fn run(fixture: &str, state: &str, saved: Option<&Value>, regression: bool) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.current_dir(dir.path())
        .args([
            "--exact",
            "registered::checks_registered_cases_against_the_saved_path_or_input",
        ])
        .env("CORPUS_TEST_FIXTURE", fixture)
        .env("CORPUS_TEST_STATE", state)
        .env_remove("VERIFICABLE_CORPUS_V1");
    let token = saved.map(|s| &s["case"]["replay"]);
    let seed = (saved.is_none() && !matches!(fixture, "early" | "ranks")).then_some(84);
    cmd.env(
        "VERIFICABLE_DST_V1",
        json!([seed, null, token, "2021"]).to_string(),
    );
    if regression {
        let entry = saved.unwrap();
        cmd.env(
            "VERIFICABLE_CORPUS_V1",
            json!({
                "case": entry["checksum"],
                "observations": entry["case"]["observations"],
                "failure": entry["case"]["failure"]
            })
            .to_string(),
        );
    }
    let result = cmd.output().unwrap();
    let event: Value =
        serde_json::from_slice(&fs::read(dir.path().join("dst-result.json")).unwrap()).unwrap();
    assert_eq!(result.status.success(), event["status"] == "passed");
    event
}

fn report(engine: &str, event: &Value) -> Value {
    let method = if engine == "tokio" { "pbt" } else { "dst" };
    let failure = &event["failure"];
    let target = json!({
        "name": event["name"], "status": "failed", "property": engine, "dst": event,
        "methods": [{"name":method, "status":"failed"}],
        "failure": {
            "method":method, "message":failure["reason"], "replay":failure["replay"],
            "input": {"case": failure["input"].to_string()}
        }
    });
    json!({
        "scope":"project", "status":"failed", "exit_code":7,"verified":false,"error":null,
        "files":[{"path":"../../ignored", "edition":"2021", "status":"failed",
                  "exit_code":7, "verified":false, "error":null, "targets":[target]}]
    })
}

fn save(engine: &str, name: &str, event: &Value) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let selected = corpus::scenario("shop", name);
    let report = report(engine, event);
    for (field, value) in [
        ("replay", Value::Null),
        ("input", json!(10)),
        ("details_truncated", json!(true)),
        ("trace_truncated", json!(true)),
        ("choices_truncated", json!(true)),
        ("trace", json!("edited")),
        ("states", json!("edited")),
        ("reason", json!("edited")),
    ] {
        let mut edited = report.clone();
        edited["files"][0]["targets"][0]["dst"]["failure"][field] = value;
        assert!(selected.save(dir.path(), &edited.to_string()).is_err());
    }
    if engine == "turmoil" {
        for (key, value) in [
            ("paths", json!(1)),
            ("steps", json!(1)),
            ("schedule_controlled", json!(true)),
        ] {
            let mut edited = report.clone();
            edited["files"][0]["targets"][0]["dst"][key] = value;
            assert!(selected.save(dir.path(), &edited.to_string()).is_err());
        }
    }
    let saved = selected.save(dir.path(), &report.to_string()).unwrap();
    let text = fs::read_to_string(dir.path().join(format!("{}.json", saved.id))).unwrap();
    assert!(!text.contains("ignored"));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_thread_panic_before_the_first_choice_replays_without_allowing_empty_passes() {
    let event = run("early", "panic", None, false);
    assert_eq!(event["status"], "failed");
    assert_eq!(event["paths"], 1);
    assert_eq!(event["steps"], 0);
    assert_eq!(event["failure"]["input"], 2);
    assert_eq!(event["failure"]["trace"], "[]");
    assert_eq!(event["failure"]["reason"], "thread worker panicked");
    let saved = save("threads", "early", &event);
    let once = run("early", "panic", Some(&saved), false);
    assert_eq!(once["failure"]["reproduced"], true);
    assert_eq!(once["failure"]["replay"], event["failure"]["replay"]);
    let retry = |state| run("early", state, Some(&saved), true);
    let same = retry("panic");
    assert_eq!(same["status"], "failed");
    assert_eq!(same["corpus"]["case"], saved["checksum"]);
    assert_eq!(same["corpus"]["outcome"], "same_failure");
    for state in ["changed", "load"] {
        assert_eq!(retry(state)["status"], "input_error", "{state}");
    }

    // A short-circuit return also takes zero steps. Even matching snapshots
    // cannot turn a changed property into a pass without a shared operation.
    let event = run("early", "check", None, false);
    assert_eq!(event["failure"]["trace"], "[]");
    assert_eq!(event["failure"]["reason"], "failed property");
    let empty = save("threads", "early", &event);
    let retry = run("early", "return", Some(&empty), true);
    assert_eq!(retry["status"], "input_error");
}

#[test]
fn equal_model_ranks_do_not_hide_different_decisions_or_states() {
    let dir = tempfile::tempdir().unwrap();
    let selected = corpus::scenario("shop", "ranks");
    let record = |state| run("ranks", state, None, false);
    let save = |event: &Value| selected.save(dir.path(), &report("model", event).to_string());
    let original = record("broken");
    let saved = save(&original).unwrap();
    assert!(saved.created);
    let file = dir.path().join(format!("{}.json", saved.id));
    let bytes = fs::read(&file).unwrap();
    let first = &original["failure"];
    assert_eq!(original["seed"], 42);
    assert_eq!(first["schedule_seed"], 42);
    assert_eq!(first["path_seed"], Value::Null);
    assert_eq!(first["input"], 9);
    assert_eq!(first["trace"], "[Decision { runnable: [0], chosen: 0 }]");
    assert_eq!(first["states"], "[false, false, true]");
    let other = record("other");
    assert_ne!(other["failure"]["reason"], first["reason"]);
    let duplicate = save(&other).unwrap();
    assert!(!duplicate.created);
    assert_eq!(duplicate.id, saved.id);

    let renumbered = record("renumbered");
    assert_eq!(
        renumbered["failure"]["trace"],
        "[Decision { runnable: [1], chosen: 1 }]"
    );
    assert_eq!(renumbered["failure"]["states"], first["states"]);
    let changed = record("changed");
    assert_eq!(changed["failure"]["trace"], first["trace"]);
    assert_ne!(changed["failure"]["states"], first["states"]);
    for event in [renumbered, changed] {
        assert_eq!(event["failure"]["input"], first["input"]);
        assert_eq!(event["failure"]["reason"], first["reason"]);
        assert!(
            matches!(save(&event), Err(verificable::Error::Input(s)) if s.contains("conflict"))
        );
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn checks_registered_cases_against_the_saved_path_or_input() -> Result<(), String> {
    if let Ok(fixture) = env::var("CORPUS_TEST_FIXTURE") {
        return child(&fixture, env::var("CORPUS_TEST_STATE").unwrap());
    }
    for (engine, paths, steps) in [
        ("model", 2, 2),
        ("threads", 4, 8),
        #[cfg(feature = "tokio")]
        ("sim", 4, 16),
        #[cfg(feature = "tokio")]
        ("tokio", 0, 0),
        #[cfg(feature = "tokio")]
        ("turmoil", 0, 0),
    ] {
        let event = run(engine, "broken", None, false);
        assert_eq!(event["status"], "failed");
        assert_eq!(event["seed"], 84);
        assert_eq!(event["inputs"], 2);
        assert_eq!(event["failure"]["input"], 9);
        assert_eq!(event["paths"], paths, "{engine}");
        assert_eq!(event["steps"], steps, "{engine}");
        let entry = save(engine, "payment", &event);
        let retry = |state| run(engine, state, Some(&entry), true);
        for (state, outcome) in [
            ("broken", "same_failure"),
            ("fixed", "passed"),
            ("other", "different_failure"),
            ("broken", "same_failure"),
        ] {
            let got = retry(state);
            assert_eq!(got["corpus"]["case"], entry["checksum"]);
            assert_eq!(got["corpus"]["outcome"], outcome);
        }
        assert_eq!(retry("missing")["status"], "input_error");
        let once = run(engine, "fixed", Some(&entry), false);
        if matches!(engine, "tokio" | "turmoil") {
            assert_eq!(once["status"], "not_reproduced");
            assert_eq!(once["replay_outcome"], "passed");
            assert_eq!(once["paths"], 0);
        } else {
            assert_eq!(once["status"], "input_error");
            assert_eq!(retry("changed")["status"], "input_error");
            if engine == "model" {
                assert_eq!(retry("renumbered")["status"], "input_error");
            }
            if engine == "sim" {
                for state in ["short", "long", "seed"] {
                    assert_eq!(retry(state)["status"], "input_error", "{state}");
                }
            }
        }
    }
    Ok(())
}
