//! Run `cargo run --locked --example targeted`. Copy a printed replay
//! command to check just that sample. The two implementations receive the
//! same budgets and seed. Discovery stops at the first confirmed violation.
//! A sampled run says nothing about inputs outside that run.

use std::error::Error;
use verificable::testing::{
    cases::Generator,
    search::{self, Config, Feedback, Mode, Report, Sample, Status},
};

// New jobs, retries and completions in one interval.
type Load = (u16, u16, u16);
type Saved = Sample<Load, u16, String>;

fn generate(g: &mut Generator) -> Load {
    let mut count = || g.number(130) as u16;
    (count(), count(), count())
}

fn requires(&(new, retries, done): &Load) -> bool {
    done <= new + retries
}

fn evaluate(&(new, retries, done): &Load, narrow: bool) -> Feedback<u16, String> {
    let pending = new + retries - done;
    // The old queue stored its outstanding job count in a single byte.
    let stored = if narrow {
        u16::from(pending as u8)
    } else {
        pending
    };
    Feedback {
        score: i128::from(pending),
        result: stored,
        check: if stored + done == new + retries {
            Ok(())
        } else {
            Err("lost jobs".into())
        },
    }
}

fn exercise(mode: Mode, narrow: bool) -> Report<Load, u16, String> {
    let config = Config {
        seed: 42,
        mode,
        cases: 32,
        attempts: 128,
        shrink: 64,
    };
    search::run(config, generate, requires, |input| evaluate(input, narrow))
}

fn command(name: &str, sample: &Saved) -> Result<(), Box<dyn Error>> {
    // This example records only numbers, flags and fixed labels.
    let json = serde_json::to_string(sample)?;
    println!("cargo run --locked --example targeted -- --replay {name} '{json}'");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, name, json] if flag == "--replay" && matches!(name.as_str(), "broken" | "fixed") => {
            let saved: Saved = serde_json::from_str(json)?;
            saved
                .replay(generate, requires, |input| {
                    evaluate(input, name == "broken")
                })
                .map_err(|reason| format!("could not reproduce {name} sample, {reason}"))?;
            println!(
                "{name} reproduced input={:?} {:?}",
                saved.input, saved.feedback
            );
            return Ok(());
        }
        [] => {}
        _ => return Err("expected --replay broken|fixed '<sample JSON>'".into()),
    }

    for name in ["broken", "fixed"] {
        for mode in [Mode::Ordinary, Mode::Targeted] {
            let report = exercise(mode, name == "broken");
            let config = report.config;
            let best = report.best().expect("at least one passing input");
            println!(
                "{name} {mode:?} seed={} cases={} attempts_limit={} shrink_limit={} \
                 status={:?} inputs={} attempts={} targeted={} rejected={} duplicates={} \
                 best_passing_score={} input={:?}",
                config.seed,
                config.cases,
                config.attempts,
                config.shrink,
                report.status,
                report.samples.len(),
                report.attempts,
                report.targeted,
                report.rejected,
                report.duplicates,
                best.feedback.score,
                best.input
            );
            if name == "broken" && mode == Mode::Targeted {
                assert_eq!(report.status, Status::Failed);
                let original = report.failure().unwrap();
                let smaller = report.shrunk.as_ref().unwrap();
                println!(
                    "lost jobs at {:?}, reduced to {:?} in {} tries, pending={} stored={}",
                    original.input,
                    smaller.input,
                    report.shrink_attempts,
                    smaller.feedback.score,
                    smaller.feedback.result,
                );
                command(name, original)?;
                command(name, smaller)?;
            } else {
                assert_eq!(report.status, Status::Sampled);
                if mode == Mode::Targeted {
                    command(name, best)?;
                }
            }
        }
    }
    Ok(())
}

#[test]
fn saved_failures_replay_only_with_the_narrow_counter() {
    let broken = exercise(Mode::Targeted, true);
    assert_eq!(broken.status, Status::Failed);
    let first = broken.failure().unwrap();
    let smaller = broken.shrunk.as_ref().unwrap();
    assert!(first.targeted);
    assert_eq!((smaller.feedback.score, smaller.feedback.result), (256, 0));
    for sample in [first, smaller] {
        let json = serde_json::to_string(sample).unwrap();
        let saved: Saved = serde_json::from_str(&json).unwrap();
        saved
            .replay(generate, requires, |x| evaluate(x, true))
            .unwrap();
        assert_eq!(
            saved.replay(generate, requires, |x| evaluate(x, false)),
            Err(search::ReplayError::Failure)
        );
    }
    let fixed = exercise(Mode::Targeted, false);
    assert_eq!(fixed.status, Status::Sampled);
    assert_eq!(fixed.best().unwrap().input, first.input);
}
