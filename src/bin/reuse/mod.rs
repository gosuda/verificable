//! Recognize the two execution controls without exposing them to subprocesses.
//! Preserve values, literal paths and the original command's usage errors.
use std::ffi::OsString;
use verificable::incremental::{self, Mode};

type Result = std::result::Result<(), (u8, String)>;

fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--function"
            | "--edition"
            | "--timeout"
            | "--keep"
            | "--cases"
            | "--miri-cases"
            | "--max-failures"
            | "--examples"
            | "--classify"
            | "--cover"
            | "--seed"
            | "--replay"
            | "--dst-replay"
            | "--package"
            | "--target"
            | "--features"
            | "--required"
            | "--bin"
            | "--file"
            | "--in-diff"
            | "--resume"
            | "--lcov"
            | "--limit"
            | "--test"
            | "--compare"
            | "--id"
            | "--action"
            | "--nth"
            | "--baseline"
    )
}

fn execution(arg: &str) -> bool {
    matches!(
        arg,
        "check" | "test" | "mutate" | "fault" | "inventory" | "compare"
    )
}

fn reserved(arg: &str) -> bool {
    execution(arg)
        || matches!(
            arg,
            "doctor"
                | "scan"
                | "challenge"
                | "evidence"
                | "init"
                | "update-reduced"
                | "timeline"
                | "corpus"
                | "generalize"
        )
}

pub(super) fn run(
    mut args: Vec<OsString>,
    dispatch: impl FnOnce(Vec<OsString>) -> Result,
) -> Result {
    let command = args.first().and_then(|a| a.to_str()).unwrap_or_default();
    if reserved(command) && !execution(command) {
        return dispatch(args);
    }
    let mut value = false;
    let mut flag = None;
    let mut json = false;
    let mut bypass = false;
    for (i, arg) in args.iter().enumerate() {
        if std::mem::take(&mut value) {
            continue;
        }
        let Some(arg) = arg.to_str() else { continue };
        match arg {
            "--" => break,
            "--json" => json = true,
            "--incremental" | "--fresh" => {
                if flag.is_some() {
                    // Leave both controls visible to the regular parser.
                    return dispatch(args);
                }
                flag = Some((
                    i,
                    if arg == "--fresh" {
                        Mode::Refresh
                    } else {
                        Mode::Reuse
                    },
                ));
            }
            "--no-cache" | "--keep" | "--replay" | "--dst-replay" | "--inspect"
            | "--check-calls" => bypass = true,
            _ => {}
        }
        value = takes_value(arg);
    }
    if !execution(command)
        && matches!(
            command,
            "-h" | "--help" | "-V" | "--version" | "--print-skill"
        )
    {
        return dispatch(args);
    }
    let mut mode = incremental::default_mode();
    if let Some((i, selected)) = flag {
        // Never turn an argument into an init, update or write command.
        if i == 0 && args.get(1).and_then(|a| a.to_str()).is_some_and(reserved) {
            return dispatch(args);
        }
        args.remove(i);
        if mode.is_some() {
            mode = Some(selected);
        }
    }
    let Some(mode) = mode else {
        return dispatch(args);
    };
    let (result, stats) = incremental::run(mode, || {
        if bypass {
            incremental::bypass();
        }
        dispatch(args)
    });
    if !json && stats.executed + stats.reused + stats.bypassed > 0 {
        eprintln!(
            "incremental executed={} reused={} bypassed={} stored={} replayed_now={} reused_theorems={}",
            stats.executed,
            stats.reused,
            stats.bypassed,
            stats.stored,
            stats.replayed_now,
            stats.reused_theorems
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_paths_values_duplicates_and_other_commands_survive() {
        for args in [
            "test -- --incremental",
            "--keep --fresh input.rs",
            "mutate --file --fresh",
            "compare --baseline --incremental next.rs",
            "init --automation --write --fresh",
            "--fresh init",
            "test --incremental --fresh",
            "test --incremental --incremental",
            "--incremental generalize --all-tests --write",
        ] {
            let original: Vec<_> = args.split(' ').map(OsString::from).collect();
            run(original.clone(), |actual| {
                assert_eq!(actual, original);
                if args.contains("init")
                    || args.contains("generalize")
                    || args.ends_with("--incremental --incremental")
                    || args.ends_with("--incremental --fresh")
                {
                    assert!(!incremental::active());
                }
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn flags_are_scoped_to_one_check() {
        for args in [
            "test --incremental --seed 4",
            "mutate --lib --fresh",
            "--fresh -- --fresh",
        ] {
            run(args.split(' ').map(OsString::from).collect(), |actual| {
                assert!(incremental::active());
                assert_eq!(actual.len(), args.split(' ').count() - 1);
                Ok(())
            })
            .unwrap();
            assert!(!incremental::active());
        }
    }
}
