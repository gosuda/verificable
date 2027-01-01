use super::*;

fn plan(unit: Unit, samples: u64) -> Mode {
    Mode::Iid { unit, samples }
}

// Fixed counts test the decision rule. These fixtures do not generate IID data.
fn measured(samples: u64, hits: u64, rules: &[Requirement]) -> Distribution {
    let mut d = Distribution::new(plan(Unit::Input, samples), rules).unwrap();
    for i in 0..samples {
        d.observe(
            Unit::Input,
            Phase::Explore,
            if i < hits {
                vec!["loss", "done", "loss", "other"]
            } else {
                vec!["done", "other"]
            },
        );
    }
    d
}

#[test]
fn a_second_rate_costs_confidence_even_on_the_same_sample() {
    let rate = input("loss", 0, Some((38, 100)));
    let one = measured(1000, 420, &[rate.clone(), input("done", 1000, None)])
        .finish(true)
        .unwrap();
    assert!(one.passed());
    let value = one.json();
    assert_eq!(value["mode"], "iid");
    assert_eq!(value["unit"], "input");
    assert_eq!(value["samples"], 1000);
    assert_eq!(value["confidence"]["method"], "hoeffding_bonferroni");
    assert_eq!(value["confidence"]["comparisons"], 1);
    assert_eq!(value["confidence"]["family_error"], json!([1, 20]));
    assert_eq!(one.labels[0].lower_bound, None);
    assert_eq!(one.labels[1].lower_bound, Some((381, 1000)));
    assert_eq!(one.labels[2].lower_bound, None);
    let two = measured(1000, 420, &[rate, input("done", 0, Some((9, 10)))])
        .finish(true)
        .unwrap();
    assert_eq!(two.status, Status::Insufficient);
    assert!(two.complete);
    assert!(!two.passed());
    assert_eq!(two.json()["confidence"]["comparisons"], 2);
    assert_eq!(two.labels[0].lower_bound, Some((956, 1000)));
    assert_eq!(two.labels[1].lower_bound, Some((376, 1000)));
    for token in [
        "hoeffding_bonferroni",
        "comparisons=2",
        "376/1000",
        "insufficient",
    ] {
        assert!(two.text().contains(token));
    }
}

#[test]
fn a_perfect_tiny_sample_cannot_establish_a_positive_rate() {
    let rule = Requirement::path("retry", 1).fraction(1, 100);
    let mut d = Distribution::new(plan(Unit::Path, 1), &[rule]).unwrap();
    d.observe(Unit::Path, Phase::Explore, ["retry"]);
    let report = d.finish(true).unwrap();
    assert_eq!(report.status, Status::Insufficient);
    assert_eq!(report.labels[0].lower_bound, Some((0, 1)));
    assert_eq!((report.inputs, report.paths), (0, 1));
    assert!(!report.passed());
    let count = input("loss", 4, None);
    let missed = measured(5, 3, &[count]).finish(true).unwrap();
    assert_eq!(missed.status, Status::Unmet);
    assert_eq!(missed.confidence, None);
}

#[test]
fn an_exact_square_radius_keeps_the_inclusive_boundary() {
    let check = |d| {
        measured(6, 4, &[input("loss", 0, Some((1, d)))])
            .finish(true)
            .unwrap()
    };
    let tie = check(6);
    assert!(tie.passed());
    assert_eq!(tie.confidence.unwrap().radius, 3);
    assert_eq!(tie.labels[1].lower_bound, Some((1, 6)));
    assert_eq!(check(5).status, Status::Insufficient);
}

#[test]
fn no_optional_stopping_and_no_cross_unit_inference() {
    let rule = [input("loss", 1, Some((1, 10)))];
    assert!(Distribution::new(plan(Unit::Input, 0), &rule).is_err());
    assert!(Distribution::new(plan(Unit::Path, 100), &rule).is_err());
    let mut mixed = Distribution::new(plan(Unit::Input, 1), &rule).unwrap();
    mixed.observe(Unit::Path, Phase::Explore, ["loss"]);
    assert!(mixed.finish(true).is_err());

    let mut few = Distribution::new(plan(Unit::Input, 101), &rule).unwrap();
    for _ in 0..100 {
        few.observe(Unit::Input, Phase::Explore, ["loss"]);
    }
    few.observe(Unit::Input, Phase::Replay, ["loss"]);
    let too_few = few.finish(true).unwrap();
    assert_eq!(too_few.status, Status::Insufficient);
    assert!(!too_few.complete && !too_few.passed());
    assert_eq!(too_few.labels[0].lower_bound, None);
    assert_eq!(too_few.confidence, None);
    let mut extra = measured(100, 100, &rule);
    extra.observe(Unit::Input, Phase::Explore, ["loss"]);
    assert!(extra.finish(true).is_err());

    let stopped = measured(100, 100, &rule).finish(false).unwrap();
    assert_eq!(stopped.status, Status::Incomplete);
    assert_eq!(stopped.confidence, None);
    assert!(!stopped.passed());
    assert!(stopped.labels.iter().all(|r| r.lower_bound.is_none()));
}
