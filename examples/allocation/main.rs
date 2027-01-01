// cargo run --locked --features tokio --example allocation
mod connections;
mod controller;
mod experiment;
mod service;
mod spec;
mod wire;

use serde::{Deserialize, Serialize};
use spec::Observed;
use std::time::Duration;
use verificable::testing::sim;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Input {
    workers: [u8; 2],
    lose: bool,
}

const INPUT: Input = Input {
    workers: [7, 9],
    lose: true,
};
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Messages,
    Overwrite,
    NoSplits,
    Streams,
    AllSplits,
    OneRead,
}

fn live(input: Input, mode: Mode) -> Result<Observed, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        tokio::time::timeout(TIMEOUT, spec::check(input, mode, false))
            .await
            .map_err(|_| "Tokio service timed out")?
    })
}

fn model(input: Input, mode: Mode, expected: Option<Observed>) -> sim::Runtime {
    sim::Runtime::new(async move {
        let result = sim::time::timeout(TIMEOUT, spec::check(input, mode, true))
            .await
            .map_err(|_| "sim service timed out")??;
        sim::observe(format!("{result:?}"));
        if expected.is_some_and(|live| result != live) {
            return Err("observable outcomes differ".into());
        }
        Ok(())
    })
}

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;

fn control(name: &std::ffi::OsStr) -> ResultOf<Mode> {
    match name.to_str() {
        Some("overwrite") => Ok(Mode::Overwrite),
        Some("short") => Ok(Mode::OneRead),
        _ => Err("choose overwrite or short".into()),
    }
}

fn main() -> ResultOf<()> {
    use experiment::{Saved, compare, record, replay, retry};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result =
        match args.as_slice() {
            [] => compare(28)?,
            [cmd, seed] if cmd == "run" => compare(seed.to_str().ok_or("invalid seed")?.parse()?)?,
            [cmd, name] if cmd == "record" => {
                let saved = record(control(name)?)?;
                println!("{}", saved.encode()?);
                return Ok(());
            }
            [cmd, name, file] if cmd == "replay" || cmd == "retry" => {
                let mode = control(name)?;
                let text = std::fs::read_to_string(file)?.replace("\r\n", "\n");
                let saved = Saved::decode(text.strip_suffix('\n').unwrap_or(&text))?;
                if cmd == "replay" {
                    replay(mode, &saved)?
                } else {
                    retry(mode, &saved)?
                }
            }
            _ => return Err(
                "usage: allocation [run SEED | record NAME | replay NAME FILE | retry NAME FILE]"
                    .into(),
            ),
        };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
