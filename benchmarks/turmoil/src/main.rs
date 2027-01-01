//! Independent comparison for gosuda/verificable#36.
#[cfg(unix)]
mod filesystem;
mod messages;
mod tcp;
#[cfg(test)]
mod tests;

use serde_json::{Value, json};
use std::error::Error;
use verificable::testing::{
    cases::{self, Cases, Config},
    network,
    schedule::{self, Limits, Model, Outcome},
    sim,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const REQUEST: [u8; 2] = [7, 30];
const RETRY: u64 = 5;
const DELAY: u64 = 2;
const RETX: u32 = 6;
const DUPLICATE: &str = "duplicate refund";
const NO_RECEIPT: &str = "no receipt after retry";
const CONNECT_TIMEOUT: &str = "connect timeout";
const PENDING_RETRY: &str = "receipt before retry processed";
const SEED: u64 = 36;
const LIMITS: Limits = Limits {
    paths: 64,
    samples: 16,
    steps: 256,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    FirstReply,
    EverySend,
}

struct Ledger {
    broken: bool,
    id: Option<u8>,
    balance: u8,
}

impl Ledger {
    fn new(broken: bool) -> Self {
        Self {
            broken,
            id: None,
            balance: 100,
        }
    }

    fn apply(&mut self, request: [u8; 2]) -> std::result::Result<u8, &'static str> {
        if request != REQUEST {
            return Err("unexpected refund request");
        }
        let [id, amount] = request;
        if self.broken || self.id != Some(id) {
            self.balance -= amount;
            self.id = Some(id);
        }
        match self.balance {
            70 => Ok(70),
            40 => Err(DUPLICATE),
            _ => Err("unexpected balance"),
        }
    }
}

const MODEL: &str = "turmoil-net-0.1.0/refund-first-reply/v1";
type Recording = cases::Failure<[u8; 2], sim::Step, sim::Failure, sim::State>;

fn witness(request: &[u8; 2]) -> sim::Runtime {
    tcp::start(*request, Scope::FirstReply, true, RETX)
}

fn record() -> Result<Recording> {
    let report = Cases::fixed([REQUEST])
        .with(Config {
            shrink: 0,
            ..Config::single()
        })
        .seed(SEED)
        .check(MODEL, witness, sim::Runtime::state);
    if report.status != cases::Status::Failed || report.interrupted || report.samples != 0 {
        return Err(format!(
            "failure search: {:?} {:?}",
            report.status, report.interruption
        )
        .into());
    }
    let saved = report.first_failure.ok_or("missing first failure")?;
    replay(&saved)?;
    Ok(saved)
}

fn replay(saved: &Recording) -> Result<()> {
    if saved.kind() != &sim::Failure::Root(DUPLICATE.into()) {
        return Err("not a duplicate refund".into());
    }
    saved.replay_for(MODEL, &REQUEST, witness, sim::Runtime::state)?;
    Ok(())
}

fn decode(text: &str) -> Result<Recording> {
    let text = text.replace("\r\n", "\n");
    Ok(Recording::decode(text.strip_suffix('\n').unwrap_or(&text))?)
}

fn budget(limits: Limits) -> Value {
    json!({"paths": limits.paths, "samples": limits.samples, "steps": limits.steps})
}

fn measure<M: Model>(
    limits: Limits,
    start: impl Fn() -> M,
    failure: impl Fn(&M::Failure) -> Option<&str>,
) -> Result<Value>
where
    M::Failure: std::fmt::Debug,
{
    let mut started = 0;
    let mut steps = 0;
    let mut complete = 0;
    let mut duplicates = 0;
    let mut first = None;
    let mut missing = 0;
    let mut connect_timeouts = 0;
    let mut pending = 0;
    let mut error = None;
    let search = schedule::explore_bounded(SEED, limits, start, |_, run| {
        started += 1;
        steps += run.trace.len();
        match &run.outcome {
            Outcome::Complete => complete += 1,
            Outcome::Failed(reason) => match failure(reason) {
                Some(DUPLICATE) => {
                    duplicates += 1;
                    first.get_or_insert(json!({"path": started, "steps": run.trace.len()}));
                }
                Some(NO_RECEIPT) => missing += 1,
                Some(CONNECT_TIMEOUT) => connect_timeouts += 1,
                Some(PENDING_RETRY) => pending += 1,
                _ => {
                    error = Some(format!(
                        "unexpected model error on path {started}: {reason:?}"
                    ))
                }
            },
            Outcome::Blocked | Outcome::StepLimit | Outcome::Diverged(_) => {}
        }
    });
    if let Some(message) = error {
        return Err(message.into());
    }
    let coverage = if let Some(run) = &search.interrupted {
        match run.outcome {
            Outcome::StepLimit => "step_limit",
            Outcome::Blocked => "blocked",
            _ => return Err(format!("unexpected interruption: {:?}", run.outcome).into()),
        }
    } else if started == 0 {
        "empty"
    } else if search.exhaustive() {
        "exhaustive"
    } else if search.samples > 0 && search.samples == limits.samples {
        "sampled"
    } else {
        "path_limit"
    };
    Ok(json!({
        "coverage": coverage,
        "started": started,
        "finished": search.paths,
        "steps": steps,
        "samples": search.samples,
        "seeded_samples": search.seeded_samples(),
        "receipts": complete,
        "duplicate_refunds": duplicates,
        "first_duplicate": first,
        "no_receipt": missing,
        "connect_timeouts": connect_timeouts,
        "pending_retries": pending,
    }))
}

fn socket_failure(f: &sim::Failure) -> Option<&str> {
    match f {
        sim::Failure::Root(message) => Some(message),
        _ => None,
    }
}

fn experiments() -> Result<Value> {
    #[cfg(unix)]
    let fs = filesystem::probe()?;
    #[cfg(not(unix))]
    let fs = json!({"status":"unsupported","reason":"turmoil-fs 0.1.0 requires Unix"});
    let mut rows = Vec::new();
    for (scope, limits) in [
        (
            Scope::FirstReply,
            Limits {
                steps: 16,
                ..LIMITS
            },
        ),
        (
            Scope::FirstReply,
            Limits {
                paths: 4,
                samples: 0,
                steps: 256,
            },
        ),
        (Scope::FirstReply, Limits::default()),
        (Scope::EverySend, LIMITS),
    ] {
        for broken in [true, false] {
            let message = measure(
                limits,
                || messages::start(scope, broken),
                |f| match f {
                    network::Failure::Protocol(message) => Some(message),
                    _ => None,
                },
            )?;
            let tcp = measure(
                limits,
                || tcp::start(REQUEST, scope, broken, RETX),
                socket_failure,
            )?;
            rows.push(json!({
                "scope": format!("{scope:?}"),
                "broken": broken,
                "limits": budget(limits),
                "messages": message, "tcp": tcp,
            }));
        }
    }
    let saved = record()?;
    let standard = turmoil_net::KernelConfig::default().retx_threshold;
    let recovery = measure(
        LIMITS,
        || tcp::start(REQUEST, Scope::FirstReply, true, standard),
        socket_failure,
    )?;
    Ok(json!({
        "seed": SEED, "request": REQUEST, "timeout_ticks": RETRY, "delay_ticks": DELAY,
        "retx_passes": RETX, "comparisons": rows, "filesystem": fs,
        "default_retx": {"passes": standard, "broken": true, "limits": budget(LIMITS), "tcp": recovery},
        "replay": {"decisions": saved.trace().len(), "states": saved.states().len(), "failure": saved.kind()},
    }))
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => println!("{}", serde_json::to_string_pretty(&experiments()?)?),
        [command] if command == "record" => println!("{}", record()?.encode()?),
        [command, path] if command == "replay" => {
            let text = std::fs::read_to_string(path)?;
            let saved = decode(&text)?;
            replay(&saved)?;
            println!(
                "Reproduced {DUPLICATE} in {} decisions with {} matching states",
                saved.trace().len(),
                saved.states().len()
            );
        }
        _ => return Err("usage: verificable-turmoil [record | replay FILE]".into()),
    }
    Ok(())
}
