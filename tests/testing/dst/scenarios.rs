// This file is compiled by Cargo in a separate consumer. Record observations
// outside the project so the integration test can compare actual executions.
use std::{fs::OpenOptions, io::Write, path::Path};
use verificable::testing::{cases::Cases, network::*, threads};

const OUTPUT: &str = "OBSERVATIONS";

fn log(file: &str, text: impl std::fmt::Debug) {
    let mut output = OpenOptions::new()
        .append(true)
        .create(true)
        .open(Path::new(OUTPUT).join(file))
        .unwrap();
    writeln!(output, "{text:?}").unwrap();
}

#[test]
fn ordinary() {
    log("ordinary", "ran");
}

struct Receiver {
    value: u8,
    arrivals: u8,
    total: u16,
    tick: u64,
}

impl Protocol for Receiver {
    type Payload = u8;
    type Failure = &'static str;

    fn on_event(&mut self, e: Event<u8>, net: &mut Network<u8>) -> Result<(), Self::Failure> {
        self.tick = net.now();
        match e {
            Event::Start => net.request(1, 2, 1, self.value),
            Event::Message(m) => {
                if self.arrivals == 0 {
                    self.total += u16::from(m.payload);
                }
                self.arrivals += 1;
                if self.total != u16::from(self.value) {
                    return Err("duplicate charge");
                }
            }
            Event::Timer { .. } => unreachable!(),
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        log(
            "network",
            (self.value, self.arrivals, self.total, self.tick),
        );
        true
    }
}

fn start(&value: &u8) -> Simulation<Receiver> {
    Simulation::new(Receiver {
        value,
        arrivals: 0,
        total: 0,
        tick: 0,
    })
}

fn observe(s: &Simulation<Receiver>) -> (u64, u8, u16) {
    (s.now(), s.protocol.arrivals, s.protocol.total)
}

verificable::dst_test!(
    delivery,
    model,
    Cases::any::<u8>().requires(|&n| n > 0).seed(42),
    start,
    observe,
);

fn check(input: &threads::Input, path: &threads::Execution) -> Result<(), String> {
    let end = path.states.last().unwrap();
    log("threads", (input, path));
    let price = input.amounts[0];
    let expected = input.initial.checked_div(price).unwrap_or(2).min(2);
    let approvals = end.returns.iter().filter(|&&r| r == Some(true)).count() as u64;
    if approvals != expected || end.value != input.initial - expected * price {
        return Err("wrong approval or balance".into());
    }
    Ok(())
}

verificable::dst_test!(
    withdraw,
    threads,
    Cases::any::<(u8, u8)>().seed(42),
    include_str!("fixtures/withdraw.rs"),
    |&(n, a)| threads::Input {
        initial: n.into(),
        amounts: vec![a.into(); 2]
    },
    check,
);
