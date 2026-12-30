use super::*;
use crate::testing::cases::Cases;

const SAVE: &str = "refund.save";

#[test]
fn a_lost_reply_commits_once_and_retrying_the_same_id_can_pay_twice() {
    let plan = Plan::new().on(SAVE, 1, Action::LoseResponse);
    let batch = Cases::fixed([(17, plan)]).prepare();
    let &(id, ref plan) = batch.inputs().next().unwrap();
    for deduplicate in [false, true] {
        let mut faults = plan.injector().unwrap();
        let mut paid = 0;
        let mut attempts = Vec::new();
        let mut save = |id| {
            if !deduplicate || !attempts.contains(&id) {
                paid += 100;
            }
            attempts.push(id);
            Ok::<_, &str>(paid)
        };
        assert_eq!(faults.call(SAVE, || save(id)), Err(Error::ResponseLost));
        let expected = if deduplicate { 100 } else { 200 };
        assert_eq!(faults.call(SAVE, || save(id)), Ok(expected));
        assert_eq!(attempts, [17, 17]);
        assert_eq!(paid, expected);
        faults.finish().unwrap();
        assert_eq!(faults.trace()[0].outcome, Outcome::ResponseLost);
        assert_eq!(faults.trace()[1].outcome, Outcome::Returned);
    }
}

#[test]
fn points_count_independently_and_a_failure_skips_the_operation() {
    let mut faults = Plan::new().on(SAVE, 2, Action::Fail).injector().unwrap();
    let mut count = 0;
    for name in [SAVE, "read", SAVE, SAVE] {
        let result = faults.call(name, || {
            count += 1;
            Ok::<_, &str>(count)
        });
        if faults.trace().len() == 3 {
            assert_eq!(result, Err(Error::Injected));
        } else {
            assert_eq!(result, Ok(count));
        }
    }
    assert_eq!(count, 3);
    let calls: Vec<_> = faults
        .trace()
        .iter()
        .map(|event| (event.point.as_str(), event.nth, event.action))
        .collect();
    assert_eq!(
        calls,
        [
            (SAVE, 1, None),
            ("read", 1, None),
            (SAVE, 2, Some(Action::Fail)),
            (SAVE, 3, None),
        ]
    );
    faults.finish().unwrap();
}

#[test]
fn a_partial_write_leaves_only_the_prefix_and_allows_a_suffix_retry() {
    let plan = Plan::new().on("log", 1, Action::PartialWrite(2));
    let mut faults = plan.injector().unwrap();
    let mut log = b"old".to_vec();
    let bytes = b"abcd";
    let n = faults.write("log", &mut log, bytes).unwrap();
    assert_eq!(n, 2);
    assert_eq!(log, b"oldab");
    assert_eq!(faults.trace()[0].operation, Operation::Write { bytes: 4 });
    assert_eq!(faults.trace()[0].outcome, Outcome::Written(2));
    assert_eq!(faults.write("log", &mut log, &bytes[n..]).unwrap(), 2);
    assert_eq!(log, b"oldabcd");
    faults.finish().unwrap();
}

#[test]
fn a_storage_error_is_never_a_lost_reply() {
    let mut faults = Plan::new()
        .on(SAVE, 1, Action::LoseResponse)
        .injector()
        .unwrap();
    let result = faults.call(SAVE, || Err::<(), _>("disk full"));
    assert_eq!(result, Err(Error::Operation("disk full")));
    assert_eq!(faults.trace()[0].outcome, Outcome::OperationError);
    assert_eq!(faults.call(SAVE, || Ok::<_, &str>(7)), Ok(7));
    assert_eq!(
        faults.finish(),
        Err(PlanError::NotApplied {
            point: SAVE.into(),
            nth: 1,
            action: Action::LoseResponse,
        })
    );
}

#[test]
fn plans_reject_invalid_rules_and_missed_faults() {
    for plan in [
        Plan::new().on("  ", 1, Action::Fail),
        Plan::new().on(SAVE, 0, Action::Fail),
        Plan::new().on(SAVE, 1, Action::PartialWrite(0)),
        Plan::new()
            .on(SAVE, 1, Action::Fail)
            .on(SAVE, 1, Action::LoseResponse),
    ] {
        let encoded = serde_json::to_string(&plan).unwrap();
        let decoded: Plan = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, plan);
        assert!(decoded.injector().is_err());
    }
    let mut faults = Plan::new().on(SAVE, 2, Action::Fail).injector().unwrap();
    faults.call(SAVE, || Ok::<_, &str>(())).unwrap();
    assert_eq!(
        faults.finish(),
        Err(PlanError::NotApplied {
            point: SAVE.into(),
            nth: 2,
            action: Action::Fail,
        })
    );
}

#[test]
fn incompatible_actions_leave_storage_untouched_and_prevent_success() {
    for action in [
        Action::LoseResponse,
        Action::PartialWrite(2),
        Action::PartialWrite(3),
    ] {
        let mut faults = Plan::new().on("log", 1, action).injector().unwrap();
        let mut log = Vec::new();
        assert!(matches!(
            faults.write("log", &mut log, b"ab"),
            Err(Error::Invalid(PlanError::Incompatible { .. }))
        ));
        assert!(log.is_empty());
        assert!(matches!(
            faults.finish(),
            Err(PlanError::Incompatible { .. })
        ));
    }
    let mut faults = Plan::new()
        .on(SAVE, 1, Action::PartialWrite(1))
        .injector()
        .unwrap();
    let result = faults.call(SAVE, || -> Result<(), ()> { panic!("must not run") });
    assert!(matches!(
        result,
        Err(Error::Invalid(PlanError::Incompatible { .. }))
    ));
    assert!(matches!(
        faults.finish(),
        Err(PlanError::Incompatible { .. })
    ));
}
