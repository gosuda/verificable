//! Registered simulations and async property tests shared by Cargo and the
//! project checker.
//!
//! Add Verificable as a dev-dependency and write one [`crate::dst_test!`] per
//! scenario at the top level of `tests/verificable_dst.rs`. Cargo discovers the
//! generated tests normally. Project mode builds just that target and runs only
//! those tests. Existing `init --test` registrations keep checking their pinned
//! source files. A file argument to the CLI still checks just that file.
//! Leave Cargo's regular test discovery and harness enabled. Put direct,
//! unconditional declarations in this one file. Other tests, module trees,
//! conditional registrations and alternative test targets are outside this
//! convention. Keep a current lockfile and cached dependencies for the CLI.
//! A CLI `--seed` overrides each scenario's seed, and `--cases` changes the
//! requested generated count. It leaves fixed input lists intact.
//! With [`crate::requires!`], `dst.probes` counts independent precondition
//! checks separately from `dst.attempts`. Probes never count as model paths.
//! For controlled schedules, `dst.samples` counts finished samples, including
//! failures and the first two round robins on each input. `dst.seeded_samples`
//! counts only those drawn from the seed. `dst.seeded_starts` also includes
//! a seeded path interrupted before finishing. Exact replay draws no samples.
//! Real Tokio and Turmoil have no controlled sampling counts.
//! JSON summaries with `seed_scope` set to `default` retain the project seed.
//! Read `targets[].dst.seed` for each scenario. A single replay reports its
//! original seed at every level.
//! Replay sorts JSON object keys and preserves integer digits. If a number
//! could lose precision outside the `i64`/`u64` range, `dst.failure.input`
//! holds the JSON text and `dst.failure.input_encoding` is `"json-text"`.
//! The project's `failure.input.case` contains that text without extra quotes.
//!
//! A failure counts even when no command fits. `dst.failure.replay_available`
//! indicates whether `replay` holds a token of at most 24,000 characters.
//! A missing command leaves `replay` null and records the choices separately.
//! For inputs or choices over 512 KiB the receipt keeps a prefix, the byte
//! count and a SHA-256 digest. A partial input has encoding `"json-prefix"`.
//! `details_truncated` marks previews of long traces, states or reasons.
//! Each preview fits in 16 KiB. Replay still checks the full observations.
//!
//! Only use trusted projects, including their build scripts, dependencies and
//! test code. Compilation and test execution are not sandboxed. The CLI uses
//! a private target directory, Cargo's frozen resolution and a private working
//! directory for the tests. Use `include_str!` for a thread source, not a path
//! relative to the current directory.
//!
//! A replay token includes the concrete input, so keep it private. Use small
//! inputs with a lossless JSON encoding and stable, complete Debug output for
//! decisions, failures and observations. Checksums detect accidental changes,
//! not malicious scenarios or records.
mod model;
mod replay;
#[cfg(feature = "tokio")]
mod runtime;
mod thread;

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "tokio"))]
mod tests_runtime;

/// The Tokio runtime used by registered property tests. A project can
/// enable additional features on a compatible Tokio 1.x dependency.
#[cfg(feature = "tokio")]
pub use ::tokio;
pub use model::model;
pub(super) use replay::{Replay, digest};
#[cfg(feature = "tokio")]
pub use runtime::{sim, tokio, turmoil};
pub use thread::threads;

use super::{
    Edition,
    cases::{Batch, Cases, Report, Sampling, Status},
};
use crate::Error;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{env, fs::File, path::Path};

pub(super) fn input_only(engine: &str) -> bool {
    matches!(engine, "tokio" | "turmoil")
}

/// Register a scenario as an ordinary Cargo integration test. No generated
/// registry, additional `init` or hand-written test wrapper is needed.
///
/// `model` takes [`Cases`], a constructor for any [`super::schedule::Model`]
/// (including [`super::network::Simulation`]) and an observation function.
/// Report violations through the model's error type. `threads` takes [`Cases`],
/// supported scoped-thread Rust source, an input mapping and an independent
/// `fn(&threads::Input, &threads::Execution) -> Result<(), String>` property.
/// It checks every completed execution, including rejected operations.
///
/// Enable the `tokio` feature on the Verificable dev-dependency to pass an
/// owned case to an async property. Return `()` or `Result<(), String>`.
/// `tokio` starts a fresh current-thread runtime with paused Tokio time and
/// all available I/O drivers for each input. Await task handles to check
/// their results. Only failures observed by the property count. Timeouts
/// on the paused clock can elapse before external I/O completes. Call
/// `tokio::time::resume()` when the property needs wall time.
///
/// ```
/// # #[cfg(feature = "tokio")]
/// # mod example {
/// use verificable::testing::{cases::Cases, dst::tokio};
///
/// verificable::dst_test!(joined, tokio, Cases::any::<u8>().seed(42),
///     |n| async move {
///         let task = tokio::spawn(async move { n });
///         assert_eq!(task.await.unwrap(), n);
///     });
/// # }
/// ```
///
/// Use `sim` with the same feature for a controlled property. Build the
/// body with `verificable::testing::sim` operations and record any additional
/// state relevant to the property with `sim::observe`. A replay must match
/// the decisions, observed events and failure on that path.
///
/// ```
/// # #[cfg(feature = "tokio")]
/// # mod example {
/// use verificable::testing::{cases::Cases, sim};
///
/// verificable::dst_test!(scheduled, sim, Cases::fixed([1u8, 3]),
///     |n| async move {
///         let task = sim::spawn(async move { n });
///         let result = task.await.unwrap();
///         sim::observe(result.to_string());
///         assert_eq!(result, n);
///     });
/// # }
/// ```
///
/// ```
/// use verificable::testing::{cases::Cases, network::*};
///
/// struct Receiver { value: u8, seen: bool }
/// impl Protocol for Receiver {
///     type Payload = u8;
///     type Failure = &'static str;
///     fn on_event(&mut self, e: Event<u8>, net: &mut Network<u8>) -> Result<(), Self::Failure> {
///         match e {
///             Event::Start => net.request(1, 2, 1, self.value),
///             Event::Message(m) if m.payload != self.value => return Err("wrong payload"),
///             Event::Message(_) => self.seen = true,
///             Event::Timer { .. } => {}
///         }
///         Ok(())
///     }
///     fn finished(&self) -> bool { true } // loss is allowed
/// }
///
/// verificable::dst_test!(delivery, model, Cases::any::<u8>().seed(42),
///     |&value| Simulation::new(Receiver { value, seen: false }),
///     |s| (s.now(), s.protocol.seen));
/// ```
///
/// Use direct, unconditional invocations with simple names in
/// `tests/verificable_dst.rs`. The CLI compares them to the compiled tests.
/// `cargo test` fails for incomplete searches and violations. The CLI reports
/// exit 6 for tested scenarios, 7 for violations and 8 for incomplete searches.
/// When a replay token is available, both print the same
/// `cargo verificable test --dst-replay TOKEN`. Replay checks the current
/// admission rules. The `sim` engine also checks the declared seed and
/// restores the effective seed, including an original CLI override.
///
/// Use `turmoil` with the same feature for multiple simulated hosts. A
/// synchronous setup closure registers hosts and at least one client on
/// `testing::turmoil::World`. Each input starts a new world.
///
/// Real Tokio and Turmoil retry only the input. They cannot reproduce scheduling,
/// I/O or clock decisions. A retry compares the observed failure kind and
/// message. Non-text panic payloads share one marker. The JSON field
/// `dst.replay_outcome` is `same_failure` or `different_failure` when the
/// retry fails (exit 7). A passing retry reports `passed` and leaves the
/// recorded failure unconfirmed (exit 8).
#[macro_export]
macro_rules! dst_test {
    ($name:ident, $engine:ident, $($arg:expr),+ $(,)?) => {
        mod $name {
            #[allow(unused_imports)]
            use super::*;

            #[test]
            fn __verificable_dst() -> ::std::result::Result<(), ::std::string::String> {
                $crate::testing::dst::run(
                    env!("CARGO_PKG_NAME"), env!("CARGO_MANIFEST_DIR"),
                    stringify!($name), stringify!($engine),
                    |ctx| $crate::testing::dst::$engine(ctx, $($arg),+),
                )
            }
        }
    };
}

pub(super) const CONTROLS: &str = "VERIFICABLE_DST_V1";
pub(super) const RECEIPT: &str = "dst-result.json";

// Never publish compiler output, paths or arbitrary text from the child
// process as a diagnostic stage.
pub(super) fn thread_stage(name: &str) -> Option<&'static str> {
    ["thread-source", "thread-build", "threads"]
        .into_iter()
        .find(|&stage| stage == name)
}

/// Explicit CLI controls. Omitted flags leave the scenario's config intact.
#[doc(hidden)]
#[derive(Default)]
pub struct Options {
    pub seed: Option<u64>,
    pub cases: Option<usize>,
    pub replay: Option<String>,
}

#[doc(hidden)]
pub struct Context<'a> {
    package: &'a str,
    root: &'a Path,
    name: &'a str,
    engine: &'a str,
    seed: Option<u64>,
    count: Option<usize>,
    replay: Option<Replay>,
    edition: Option<Edition>,
}

impl Context<'_> {
    fn prepare<'a, C: Serialize + DeserializeOwned + Eq>(
        &self,
        cases: Cases<'a, C>,
    ) -> Result<Batch<'a, C>, Error> {
        let input = self.replay.as_ref().map(Replay::input).transpose()?;
        let seed = self.replay.as_ref().map(|r| r.seed).or(self.seed);
        let batch = cases.for_dst(seed, self.count, input);
        if self.replay.is_some() && batch.plans().len() != 1 {
            return Err(replay::changed());
        }
        Ok(batch)
    }
}

fn result<F>(report: &Report<F>, failure: Option<Value>, sampling: Option<Sampling>) -> Value {
    let status = match report.status {
        Status::Passed | Status::Sampled if report.steps == 0 => "empty",
        Status::Passed => "passed",
        Status::Sampled => "sampled",
        Status::Empty => "empty",
        Status::Exhausted => "exhausted",
        Status::Interrupted => "interrupted",
        Status::Error => "error",
        Status::Failed => "failed",
    };
    let mut event = json!({
        "status": status, "seed": report.seed, "inputs": report.inputs,
        "generation": report.generation.map(|mode| mode.as_str()), "probes": report.probes,
        "attempts": report.attempts, "rejected": report.rejected, "duplicates": report.duplicates,
        "exhausted": report.exhausted, "paths": report.paths, "samples": report.samples,
        "steps": report.steps, "interrupted": report.interrupted, "failures": report.failures,
        "failure": failure, "error": report.error,
        "interruption": report.interruption.as_ref().map(|why| format!("{why:?}")),
    });
    if let Some(sampling) = sampling {
        event["seeded_samples"] = json!(sampling.seeded_samples);
        event["seeded_starts"] = json!(sampling.seeded_starts);
    }
    event
}

fn reproduced<C>(batch: &Batch<'_, C>, steps: usize, failure: Value) -> Value {
    json!({
        "status":"failed", "seed":batch.seed, "inputs":1, "attempts":1,
        "generation":batch.generation.map(|mode| mode.as_str()), "probes":0,
        "rejected":0, "duplicates":0, "exhausted":false, "paths":1, "samples":0,
        "seeded_samples":0, "seeded_starts":0,
        "steps":steps, "interruption":null, "interrupted":false, "failures":1, "failure":failure, "error":null,
    })
}

#[doc(hidden)]
pub fn run(
    package: &str,
    root: &str,
    name: &str,
    engine: &str,
    check: impl FnOnce(&Context<'_>) -> Result<Value, Error>,
) -> Result<(), String> {
    let controls = env::var_os(CONTROLS);
    let request: (Option<u64>, Option<usize>, Option<String>, Option<String>) =
        match controls.as_ref() {
            None => Default::default(),
            Some(text) => serde_json::from_str(text.to_str().ok_or("invalid DST request")?)
                .map_err(|_| "invalid DST request")?,
        };
    let (seed, count, token, edition) = request;
    let mut replay = token
        .as_deref()
        .map(Replay::decode)
        .transpose()
        .map_err(|e| e.to_string())?;
    if let Some(record) = &mut replay
        && let Some(expected) = env::var_os(super::corpus::CONTROL)
    {
        record.corpus = Some(
            serde_json::from_str(expected.to_str().ok_or("invalid corpus request")?)
                .map_err(|_| "invalid corpus request")?,
        );
    }
    if let Some(r) = &replay
        && (r.package != package || r.name != name || r.engine != engine)
    {
        return Err("DST replay selected the wrong scenario".into());
    }
    let ctx = Context {
        package,
        root: Path::new(root),
        name,
        engine,
        seed,
        count,
        replay,
        edition: edition.as_deref().and_then(Edition::named),
    };
    let mut event = check(&ctx).unwrap_or_else(|err| {
        let stage = match &err {
            Error::Tool { stage, .. } | Error::Launch { stage, .. } | Error::Timeout(stage)
                if engine == "threads" =>
            {
                thread_stage(stage)
            }
            _ => None,
        };
        let (status, reason) = match err {
            Error::Input(_) | Error::Syntax(_) => ("input_error", err.to_string()),
            Error::Timeout(_) => ("timeout", err.to_string()),
            _ => (
                "error",
                stage.map_or_else(
                    || "DST tool or evidence error".to_owned(),
                    |stage| format!("DST simulation failed during {stage}"),
                ),
            ),
        };
        json!({"status": status, "error": reason, "stage": stage})
    });
    event["package"] = json!(package);
    event["name"] = json!(name);
    event["engine"] = json!(engine);
    event["protocol"] = json!(1);
    if controls.is_some() {
        // The CLI gives each test its own fresh working directory. stdout
        // and stderr are user-controlled and cannot certify a test result.
        let file = File::create_new(RECEIPT).map_err(|e| e.to_string())?;
        serde_json::to_writer(file, &event).map_err(|e| e.to_string())?;
    } else {
        println!("verificable dst {event}");
        if let Some(token) = event["failure"]["replay"].as_str() {
            let action = if input_only(engine) {
                "retry input only"
            } else {
                "replay"
            };
            println!("    {action}: cargo verificable test --dst-replay {token}");
        }
    }
    match event["status"].as_str() {
        Some("passed" | "sampled") => Ok(()),
        _ => Err(format!(
            "DST {name} {}",
            event["error"]
                .as_str()
                .or(event["status"].as_str())
                .unwrap_or("missing result")
        )),
    }
}
