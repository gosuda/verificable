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
    amount: u8,
    state: &'a str,
    done: bool,
}

impl Model for Charge<'_> {
    type Id = u8;
    type Failure = String;

    fn runnable(&self) -> Option<Vec<u8>> {
        (!self.done).then(|| vec![u8::from(self.state == "renumbered")])
    }

    fn step(&mut self, _: u8) -> Result<(), String> {
        self.done = true;
        property(self.amount, self.state)
    }
}

fn child(engine: &str, state: String) -> Result<(), String> {
    let inputs = if state == "missing" {
        vec![1]
    } else {
        vec![1, 9, 10]
    };
    let cases = Cases::fixed(inputs).seed(if state == "seed" { 43 } else { 42 });
    dst::run("shop", ".", "payment", engine, |ctx| match engine {
        "model" => dst::model(
            ctx,
            cases,
            |&amount| Charge {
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

fn run(engine: &str, state: &str, saved: Option<&Value>, regression: bool) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.current_dir(dir.path())
        .args([
            "--exact",
            "registered::checks_registered_cases_against_the_saved_path_or_input",
        ])
        .env("CORPUS_TEST_ENGINE", engine)
        .env("CORPUS_TEST_STATE", state)
        .env_remove("VERIFICABLE_CORPUS_V1");
    let token = saved.map(|s| &s["case"]["replay"]);
    cmd.env(
        "VERIFICABLE_DST_V1",
        json!([saved.is_none().then_some(84), null, token, "2021"]).to_string(),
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

fn save(engine: &str, event: &Value) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let selected = corpus::scenario("shop", "payment");
    let method = if engine == "tokio" { "pbt" } else { "dst" };
    let failure = &event["failure"];
    let target = json!({
        "name": "payment", "status": "failed", "property": engine, "dst": event,
        "methods": [{"name":method, "status":"failed"}],
        "failure": {
            "method":method, "message":failure["reason"], "replay":failure["replay"],
            "input": {"case": "9"}
        }
    });
    let report = json!({
        "scope":"project", "status":"failed", "exit_code":7,"verified":false,"error":null,
        "files":[{"path":"../../ignored", "edition":"2021", "status":"failed",
                  "exit_code":7, "verified":false, "error":null, "targets":[target]}]
    });
    for (field, value) in [
        ("replay", Value::Null),
        ("input", json!(10)),
        ("details_truncated", json!(true)),
        ("trace_truncated", json!(true)),
        ("choices_truncated", json!(true)),
        ("reason", json!("edited")),
    ] {
        let mut edited = report.clone();
        edited["files"][0]["targets"][0]["dst"]["failure"][field] = value;
        assert!(selected.save(dir.path(), &edited.to_string()).is_err());
    }
    let saved = selected.save(dir.path(), &report.to_string()).unwrap();
    let text = fs::read_to_string(dir.path().join(format!("{}.json", saved.id))).unwrap();
    assert!(!text.contains("ignored"));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn checks_registered_cases_against_the_saved_path_or_input() -> Result<(), String> {
    if let Ok(engine) = env::var("CORPUS_TEST_ENGINE") {
        return child(&engine, env::var("CORPUS_TEST_STATE").unwrap());
    }
    for (engine, paths, steps) in [
        ("model", 2, 2),
        ("threads", 4, 8),
        #[cfg(feature = "tokio")]
        ("sim", 4, 16),
        #[cfg(feature = "tokio")]
        ("tokio", 0, 0),
    ] {
        let event = run(engine, "broken", None, false);
        assert_eq!(event["status"], "failed");
        assert_eq!(event["seed"], 84);
        assert_eq!(event["inputs"], 2);
        assert_eq!(event["failure"]["input"], 9);
        assert_eq!(event["paths"], paths, "{engine}");
        assert_eq!(event["steps"], steps, "{engine}");
        let entry = save(engine, &event);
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
        if engine == "tokio" {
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
