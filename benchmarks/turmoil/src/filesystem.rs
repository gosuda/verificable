//! A synchronous shim call cannot yield to sim. Choose before the call.
use crate::{LIMITS, Result, SEED};
use serde_json::{Value, json};
use std::{future::ready, io::Write};
use turmoil_fs::{Fs, FsConfig, FsContext, FsState, shim::std::fs};
use verificable::testing::{
    schedule::{self, Outcome},
    sim,
};

const PATH: &str = "/receipts";

fn installed() -> bool {
    let mut present = false;
    FsContext::current_if_set(|_| present = true);
    present
}

fn writes() -> sim::Runtime {
    sim::Runtime::new(async {
        let disk = Fs::builder().seed(SEED).build();
        let _guard = disk.enter();
        if fs::exists(PATH) {
            return Err("stale file".into());
        }
        let mut file = fs::File::create(PATH).map_err(|e| e.to_string())?;
        let mut expected = Vec::new();
        for byte in b"AB" {
            let fail = sim::select! {
                _ = ready(()) => false,
                _ = ready(()) => true,
            };
            FsContext::current(|ctx| ctx.fs.io_error_probability = if fail { 1.0 } else { 0.0 });
            let write = file.write_all(&[*byte]);
            FsContext::current(|ctx| ctx.fs.io_error_probability = 0.0);
            sim::observe(format!("write {byte} fail={fail} {write:?}"));
            match (fail, write) {
                (false, Ok(())) => expected.push(*byte),
                (true, Err(e))
                    if e.kind() == std::io::ErrorKind::Other && e.to_string() == "I/O error" => {}
                (_, other) => return Err(format!("unexpected write result {other:?}")),
            }
        }
        let bytes = fs::read(PATH).map_err(|e| e.to_string())?;
        if bytes != expected {
            return Err("wrong file contents".into());
        }
        sim::observe(String::from_utf8(bytes).map_err(|e| e.to_string())?);
        Ok(())
    })
}

fn crash(fixed_seed: Option<u64>) -> sim::Runtime {
    sim::Runtime::new(async move {
        let disk = Fs::builder()
            .seed(fixed_seed.unwrap_or(SEED))
            .block_size(1)
            .build();
        let _guard = disk.enter();
        let mut file = fs::File::create(PATH).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        fs::sync_dir("/").map_err(|e| e.to_string())?;
        file.write_all(b"AB").map_err(|e| e.to_string())?;
        drop(file);
        if fixed_seed.is_none() {
            // Replace the host generator before this crash. These seeds
            // select prefixes for this locked workload, not arbitrary draws.
            let seed = sim::select! {
                _ = ready(()) => 0,
                _ = ready(()) => 8,
                _ = ready(()) => 1,
            };
            sim::observe(format!("replacement seed {seed}"));
            FsContext::current(|ctx| ctx.fs.rng = FsState::new(FsConfig::default(), seed).rng);
        }
        disk.crash();
        let bytes = fs::read(PATH).map_err(|e| e.to_string())?;
        if !b"AB".starts_with(&bytes) {
            return Err("invalid surviving prefix".into());
        }
        sim::observe(String::from_utf8(bytes).map_err(|e| e.to_string())?);
        Ok(())
    })
}

fn contents(model: &sim::Runtime) -> Result<String> {
    let state = model.state();
    match state.events.as_slice() {
        [.., sim::Event::Observed(bytes), sim::Event::Completed(_)] if !installed() => {
            Ok(bytes.clone())
        }
        _ => Err(format!("unexpected filesystem state {state:?}").into()),
    }
}

fn enumerate(paths: usize, start: impl Fn() -> sim::Runtime) -> Result<Vec<String>> {
    let mut outcomes = Vec::new();
    let search = schedule::explore_bounded(SEED, LIMITS, start, |model, _| {
        outcomes.push(contents(model));
    });
    if !search.exhaustive() || search.failures != 0 || search.paths != paths {
        return Err(format!("filesystem exploration failed: {search:?}").into());
    }
    outcomes.into_iter().collect()
}

pub fn probe() -> Result<Value> {
    let writes = enumerate(4, writes)?;
    // Same sim decisions, different internal draws. Keep the observed bytes.
    let mut first = crash(Some(0));
    let path = schedule::run(&mut first, SEED, LIMITS.steps);
    if path.outcome != Outcome::Complete || path.trace.len() != 1 {
        return Err(format!("unexpected crash path {path:?}").into());
    }
    let mut prefixes = Vec::new();
    for seed in 0..=8 {
        let mut fresh = crash(Some(seed));
        let replay = schedule::replay(&mut fresh, &path.trace);
        if replay.outcome != Outcome::Complete || replay.trace != path.trace {
            return Err(format!("crash probe diverged at seed {seed}: {replay:?}").into());
        }
        if seed == 0 && fresh.state() != first.state() {
            return Err("same-seed crash changed observations".into());
        }
        prefixes.push(contents(&fresh)?);
    }
    let replaced = enumerate(3, || crash(None))?;
    if replaced
        .iter()
        .ne([&prefixes[0], &prefixes[8], &prefixes[1]])
    {
        return Err("replacement RNG differed from the corresponding initial seed".into());
    }
    Ok(json!({
        "status": "tested",
        "limits": crate::budget(LIMITS),
        "controlled_writes": {"paths": writes.len(), "contents": writes},
        "torn_write": {"first_seed": 0, "same_decisions": path.trace.len(), "contents": prefixes},
        "replaced_rng": {"seeds": [0, 8, 1], "paths": replaced.len(), "contents": replaced},
    }))
}
