use verificable::testing::{
    fault::{Action, Error, Outcome, Plan, PlanError},
    storage::Log,
};

#[cfg(feature = "tokio")]
#[path = "recovery/simulation.rs"]
mod simulation;

#[test]
fn only_synced_bytes_survive_a_crash() {
    let mut faults = Plan::new().injector().unwrap();
    let mut log = Log::restart(b"old");
    assert_eq!(log.append(&mut faults, "write", b"new").unwrap(), 3);
    assert_eq!(log.durable(), b"old");
    assert_eq!(log.pending(), b"new");
    let mut log = Log::restart(log.crash());
    assert_eq!(log.durable(), b"old");
    assert!(log.pending().is_empty());

    log.append(&mut faults, "write", b"n").unwrap();
    log.append(&mut faults, "write", b"ew").unwrap();
    log.sync(&mut faults, "sync").unwrap();
    assert!(log.pending().is_empty());
    log.sync(&mut faults, "sync").unwrap();
    for _ in 0..3 {
        log = Log::restart(log.crash());
        assert_eq!(log.durable(), b"oldnew");
        assert!(log.pending().is_empty());
    }
    faults.finish().unwrap();
}

#[test]
fn an_interrupted_write_stages_only_the_reported_prefix() {
    for n in 1..4 {
        let plan = Plan::new().on("write", 2, Action::PartialWrite(n));
        let mut faults = plan.injector().unwrap();
        let mut log = Log::default();
        log.append(&mut faults, "write", b"a").unwrap();
        assert_eq!(log.append(&mut faults, "write", b"bcde").unwrap(), n);
        assert_eq!(faults.trace()[1].outcome, Outcome::Written(n));
        assert_eq!(log.pending(), &b"abcde"[..1 + n]);
        assert!(log.durable().is_empty());
        // Sync has no knowledge of record boundaries.
        log.sync(&mut faults, "sync").unwrap();
        assert_eq!(log.crash(), &b"abcde"[..1 + n]);
        faults.finish().unwrap();
    }
}

#[test]
fn a_failed_sync_can_be_retried_or_abandoned() {
    let plan = Plan::new()
        .on("write", 1, Action::Fail)
        .on("sync", 1, Action::Fail);
    for retry in [false, true] {
        let mut faults = plan.injector().unwrap();
        let mut log = Log::restart(b"a");
        assert!(matches!(
            log.append(&mut faults, "write", b"lost"),
            Err(Error::Injected)
        ));
        assert!(log.pending().is_empty());
        log.append(&mut faults, "write", b"b").unwrap();
        assert!(matches!(
            log.sync(&mut faults, "sync"),
            Err(Error::Injected)
        ));
        assert_eq!(log.durable(), b"a");
        assert_eq!(log.pending(), b"b");
        if retry {
            log.sync(&mut faults, "sync").unwrap();
            assert_eq!(log.crash(), b"ab");
        } else {
            assert_eq!(log.crash(), b"a");
        }
        faults.finish().unwrap();
    }
}

#[test]
fn a_lost_sync_response_does_not_undo_the_commit() {
    let mut faults = Plan::new()
        .on("sync", 1, Action::LoseResponse)
        .injector()
        .unwrap();
    let mut log = Log::default();
    log.append(&mut faults, "write", b"record").unwrap();
    assert!(matches!(
        log.sync(&mut faults, "sync"),
        Err(Error::ResponseLost)
    ));
    assert!(log.pending().is_empty());
    assert_eq!(log.crash(), b"record");
    faults.finish().unwrap();
}

#[test]
fn invalid_actions_do_not_commit_or_discard_bytes() {
    let mut faults = Plan::new()
        .on("write", 2, Action::PartialWrite(2))
        .on("sync", 1, Action::PartialWrite(1))
        .injector()
        .unwrap();
    let mut log = Log::restart(b"a");
    log.append(&mut faults, "write", b"b").unwrap();
    assert!(matches!(
        log.append(&mut faults, "write", b"cd"),
        Err(Error::Invalid(PlanError::Incompatible { .. }))
    ));
    assert!(matches!(
        log.sync(&mut faults, "sync"),
        Err(Error::Invalid(PlanError::Incompatible { .. }))
    ));
    assert_eq!(log.pending(), b"b");
    assert_eq!(log.crash(), b"a");
    assert!(matches!(
        faults.finish(),
        Err(PlanError::Incompatible { .. })
    ));
}
