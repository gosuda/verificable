use super::*;

#[test]
fn neither_input_nor_path_counts_can_wrap() {
    for unit in [Unit::Input, Unit::Path] {
        let mut d = Distribution::new(Mode::Observed, &[]).unwrap();
        match unit {
            Unit::Input => d.inputs = u64::MAX,
            Unit::Path => d.paths = u64::MAX,
        }
        d.observe(unit, Phase::Explore, ["overflow"]);
        assert_eq!(d.finish(true), Err(Error::Overflow));
    }
}

#[test]
fn a_caught_panic_cannot_leave_a_passing_partial_sample() {
    let mut d = Distribution::new(Mode::Observed, &[Requirement::input("hit", 1)]).unwrap();
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let labels = std::iter::once("hit").chain(std::iter::from_fn(|| panic!("missing label")));
        d.observe(Unit::Input, Phase::Explore, labels);
    }));
    assert!(crashed.is_err());
    assert_eq!(d.finish(true), Err(Error::InterruptedObservation));
}

#[test]
fn simultaneous_error_stays_below_five_percent_for_every_supported_family_size() {
    let rules = (0..MAX_LABELS)
        .map(|i| Requirement::input(i.to_string(), 0).fraction(1, 2))
        .collect::<Vec<_>>();
    for m in 1..=MAX_LABELS {
        for samples in [1, 6, 31, 1000, u64::MAX] {
            let mode = Mode::Iid {
                unit: Unit::Input,
                samples,
            };
            let mut d = Distribution::new(mode, &rules[..m]).unwrap();
            // All labels absent. Set the denominator directly to test even
            // the largest permitted sample without running u64::MAX draws.
            d.inputs = samples;
            let report = d.finish(true).unwrap();
            let bound = report.confidence.unwrap();
            assert_eq!(bound.comparisons, m);
            assert_eq!(report.status, Status::Insufficient);
            let radius = bound.radius as f64;
            let error = m as f64 * (-2.0 * radius * radius / samples as f64).exp();
            assert!(
                error <= 0.05,
                "{m} comparisons, {samples} draws, error {error}"
            );
        }
    }
}
