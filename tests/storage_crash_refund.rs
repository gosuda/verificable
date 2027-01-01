#![cfg(feature = "tokio")]

include!("../examples/storage_crash.rs");

use verificable::testing::schedule::{self, Outcome};

verificable::dst_test!(recover, sim, Cases::fixed([0u8, 1, 2]), |crashes| refund(
    crashes,
    Recovery::Complete
));

#[test]
fn the_example_checks_its_recordings() {
    main().unwrap();
}

#[test]
fn a_receipt_must_cover_the_previous_payout() {
    let receipt = [b'R', ID, checksum(&PAYOUT)];
    for payout in [[0, 0, 0], [b'P', ID, 99], [b'P', ID + 1, 100]] {
        let bytes = [payout, receipt].concat();
        assert!(received(&bytes, Recovery::AnyReceipt));
        assert!(!received(&bytes, Recovery::Complete));
    }
    assert!(received(&[PAYOUT, receipt].concat(), Recovery::Complete));
}

#[test]
fn a_second_crash_can_lose_the_retried_credit() {
    for (crashes, broken, complete, failures) in [(0, 1, 1, 0), (1, 4, 4, 1), (2, 8, 11, 2)] {
        for (policy, paths, bugs) in [
            (Recovery::AnyReceipt, broken, failures),
            (Recovery::Complete, complete, 0),
        ] {
            let start = |&n: &u8| sim::Runtime::new(refund(n, policy));
            let report = Cases::fixed([crashes]).check("refund-v1", start, sim::Runtime::state);
            assert_eq!(
                (report.paths, report.failures, report.samples),
                (paths, bugs, 0)
            );
            assert!(!report.interrupted);
            if bugs == 0 {
                assert_eq!(report.status, Status::Passed);
                continue;
            }
            let failure = report.first_failure.unwrap();
            let branches: Vec<_> = failure
                .trace()
                .iter()
                .filter_map(|d| match d.chosen {
                    sim::Step::Choose { branch, .. } => Some(branch),
                    _ => None,
                })
                .collect();
            // The first counterexample loses both initial writes if it
            // can, then retains only the receipt during the last crash.
            assert_eq!(branches.len(), 2 * usize::from(crashes));
            assert_eq!(branches.last(), Some(&1));
            assert!(branches[..branches.len() - 1].iter().all(|&b| b == 0));
            let orphan = [0, 0, 0, b'R', ID, checksum(&PAYOUT)];
            let event = sim::Event::Observed(format!("storage log recovered {orphan:?}"));
            assert!(failure.states().iter().any(|s| s.events.contains(&event)));

            // Cases saves the first failure. Also replay every failing path,
            // including a receipt that survived the first crash on its own.
            let search = schedule::explore_with(
                || start(&crashes),
                |model, path| {
                    if let Outcome::Failed(kind) = &path.outcome {
                        assert_eq!(kind, failure.kind());
                        let mut fresh = start(&crashes);
                        assert_eq!(schedule::replay(&mut fresh, &path.trace), *path);
                        assert_eq!(fresh.state(), model.state());
                    }
                },
            );
            assert!(search.exhaustive());
            assert_eq!(search.failures, bugs);
        }
    }
}
