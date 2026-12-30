use verificable::testing::{
    cases::{Cases, Config},
    schedule::{Limits, Model},
};

struct Counter(u8);

impl Model for Counter {
    type Id = u8;
    type Failure = ();

    fn runnable(&self) -> Option<Vec<u8>> {
        match self.0 {
            0 => None,
            255 => Some(vec![]),
            _ => Some(vec![1, 2]),
        }
    }

    fn step(&mut self, _: u8) -> Result<(), ()> {
        self.0 -= 1;
        Ok(())
    }
}

fn start(&n: &u8) -> Counter {
    Counter(n)
}

fn observe(c: &Counter) -> u8 {
    c.0
}

fn bounded(steps: usize) -> Cases<'static, u8> {
    Cases::fixed([2]).with(Config {
        limits: Limits {
            paths: 1,
            samples: 0,
            steps,
        },
        ..Config::default()
    })
}

verificable::dst_test!(empty, model, Cases::fixed([]), start, observe);
verificable::dst_test!(no_moves, model, Cases::fixed([0]), start, observe);
verificable::dst_test!(blocked, model, Cases::fixed([255]), start, observe);
verificable::dst_test!(steps, model, bounded(1), start, observe);
verificable::dst_test!(paths, model, bounded(5), start, observe);
verificable::dst_test!(budget, model, bounded(0), start, observe);
verificable::dst_test!(
    rejected,
    model,
    Cases::any::<u8>().requires(|_| false),
    start,
    observe,
);
verificable::dst_test!(duplicates, model, Cases::generate(|_| 2), start, observe,);
verificable::dst_test!(accepted, model, Cases::fixed([1]), start, observe);
verificable::dst_test!(pressure, model, Cases::fixed(vec![7; 40]), start, observe);
