use verificable::testing::{
    cases::{Cases, ModelFailure, ReplayError, Status},
    network::{Action, Event, Fault, Network, Protocol, Simulation},
};

struct Receiver {
    value: u8,
    deliveries: u8,
}

impl Protocol for Receiver {
    type Payload = u8;
    type Failure = u8;

    fn on_event(&mut self, event: Event<u8>, net: &mut Network<u8>) -> Result<(), u8> {
        match event {
            Event::Start => net.request(1, 2, 7, self.value),
            Event::Message(m) => {
                self.deliveries += 1;
                if self.deliveries > 1 {
                    return Err(m.payload);
                }
            }
            Event::Timer { .. } => unreachable!(),
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        true
    }
}

type Model = Simulation<Receiver>;
type Saved = ModelFailure<u8, Model, (u64, u8)>;

fn start(&value: &u8) -> Model {
    Simulation::new(Receiver {
        value,
        deliveries: 0,
    })
}

fn observe(model: &Model) -> (u64, u8) {
    (model.now(), model.protocol.deliveries)
}

#[test]
fn saved_network_failure_checks_input_faults_and_observations() {
    let report = Cases::fixed([9u8]).check("delivery", start, observe);
    assert_eq!(report.status, Status::Failed);
    let original = report.first_failure.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("duplicate.case");
    std::fs::write(&path, original.encode().unwrap()).unwrap();
    let saved = Saved::decode(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(saved, original);
    assert!(
        saved
            .trace()
            .iter()
            .any(|step| matches!(step.chosen.action, Action::Send(_, Fault::Duplicate(0, 1))))
    );
    let model = saved.replay_for("delivery", &9, start, observe).unwrap();
    assert_eq!(observe(&model), (1, 2));
    assert!(matches!(
        saved.replay_for("delivery", &8, start, observe),
        Err(ReplayError::Input)
    ));
    assert!(matches!(
        saved.replay_for("delivery", &9, start, |m| (m.now(), 0)),
        Err(ReplayError::States)
    ));
    assert!(matches!(
        saved.replay_for("delivery", &9, |_| start(&8), observe),
        Err(ReplayError::Schedule(_))
    ));
}
