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

#[test]
fn replay_consumes_one_saved_input_without_generating_or_resampling() {
    let mut ctx = Context {
        package: "sample",
        root: Path::new("."),
        name: "interior",
        engine: "model",
        seed: Some(u64::MAX),
        count: None,
        replay: None,
        edition: None,
    };
    let cases = Cases::fixed([0, 9]).with(Config {
        limits: Limits {
            paths: 0,
            samples: 32,
            steps: 1,
        },
        ..Config::default()
    });
    let event = model(&ctx, cases, start, observe).unwrap();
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
