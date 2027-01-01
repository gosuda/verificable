// Compiled separately against the same src/lib.rs that Cargo just tested.
include!("src/lib.rs");

use verificable::testing::fault::{Action, Error, Outcome, Plan};

#[test]
fn trace_lost_reply() {
    let plan = Plan::new().on("Store::refund", 1, Action::LoseResponse);
    let mut faults = plan.injector().unwrap();
    let mut store = Store::default();
    let mut pay = |id| {
        let reply = faults.call("Store::refund", || store.refund(id));
        assert_eq!(store.seen, BTreeSet::from([id]));
        println!("id={id} paid={} reply={reply:?}", store.paid);
        reply
    };

    assert_eq!(pay(7), Err(Error::ResponseLost));
    assert_eq!(pay(7), Ok(()));
    faults.finish().unwrap();
    let [first, retry] = faults.trace() else {
        panic!("expected a refund and one retry");
    };
    assert_eq!(first.outcome, Outcome::ResponseLost);
    assert_eq!(retry.outcome, Outcome::Returned);
}
