use serde_json::json;
use verificable::testing::distribution::{
    Distribution, Error, MAX_LABEL_BYTES, MAX_LABELS, MAX_TAGS_PER_SAMPLE, Mode, Phase,
    Requirement, Status, Summary, Unit, from_summary, validate_label,
};

#[path = "distribution/batch.rs"]
mod batch;
#[path = "distribution/iid.rs"]
mod iid;

fn input(label: &str, min_count: u64, min_fraction: Option<(u64, u64)>) -> Requirement {
    Requirement {
        unit: Unit::Input,
        label: label.into(),
        min_count,
        min_fraction,
    }
}

fn summary() -> Summary {
    Summary {
        inputs: 3,
        attempts: 11,
        filtered: 5,
        duplicates: 3,
        labels: vec![("retry".into(), 2), ("done".into(), 3)],
        complete: true,
        exhaustive: false,
    }
}

#[test]
fn a_label_counts_once_per_sample_and_the_two_units_never_pool() {
    let rules = [
        input("retry", 2, None),
        Requirement::path("retry", 2).fraction(2, 3),
    ];
    let mut d = Distribution::new(Mode::Observed, &rules).unwrap();
    d.observe(Unit::Input, Phase::Explore, ["retry", "retry"]);
    d.observe(Unit::Input, Phase::Explore, ["done"]);
    d.observe(Unit::Path, Phase::Explore, ["retry", "retry"]);
    d.observe(Unit::Path, Phase::Explore, ["retry"]);
    d.observe(Unit::Path, Phase::Explore, None::<&str>);
    // Replaying or reducing an input cannot rescue the missed condition.
    for phase in [Phase::Replay, Phase::Shrink] {
        d.observe(Unit::Input, phase, ["retry"]);
        d.observe(Unit::Path, phase, ["never"]);
    }
    let report = d.finish(true).unwrap();
    assert_eq!((report.inputs, report.paths), (2, 3));
    assert_eq!(report.status, Status::Unmet);
    assert!(report.complete);
    assert!(!report.passed());
    let rows = &report.labels;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].label, "done");
    assert_eq!((rows[1].count, rows[1].total), (1, 2));
    assert_eq!(rows[1].status, Status::Unmet);
    assert_eq!((rows[2].count, rows[2].total), (2, 3));
    assert_eq!(rows[2].status, Status::Passed);
}

#[test]
fn an_aggregate_has_the_same_denominator_as_a_stream_of_accepted_inputs() {
    let rules = [input("retry", 2, Some((2, 3)))];
    let decoded: Summary = serde_json::from_value(json!(summary())).unwrap();
    let report = from_summary(decoded, &rules).unwrap();
    assert!(report.passed());
    let mut d = Distribution::new(Mode::Observed, &rules).unwrap();
    for labels in [vec!["retry", "done"], vec!["done"], vec!["retry", "done"]] {
        d.observe(Unit::Input, Phase::Explore, labels);
    }
    assert_eq!(report.labels, d.finish(true).unwrap().labels);
    let value = report.json();
    assert_eq!(serde_json::to_value(&report).unwrap(), value);
    assert_eq!(value["status"], "passed");
    assert_eq!(value["complete"], true);
    assert_eq!(value["mode"], "observed");
    assert_eq!(value["inputs"], 3);
    assert_eq!(value["paths"], 0);
    assert_eq!(value["labels"][1]["unit"], "input");
    assert_eq!(value["labels"][1]["label"], "retry");
    assert_eq!(value["labels"][1]["count"], 2);
    assert_eq!(value["labels"][1]["total"], 3);
    assert_eq!(value["labels"][1]["fraction"], json!([2, 3]));
    assert_eq!(value["labels"][1]["min_fraction"], json!([2, 3]));
    assert_eq!(value["labels"][1]["lower_bound"], json!(null));
    assert_eq!(
        value["diagnostics"],
        json!(["high_filtering", "high_duplication"])
    );
    let text = report.text();
    for expected in [
        "distribution=passed",
        "mode=observed",
        "inputs=3",
        "paths=0",
        "filtered=5",
        "duplicates=3",
        "high_filtering",
        "high_duplication",
        "retry",
        "2/3",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let mut changed = summary();
    changed.labels.reverse();
    assert_eq!(report.text(), from_summary(changed, &rules).unwrap().text());
}

#[test]
fn missing_labels_partial_runs_and_empty_denominators_cannot_pass() {
    let report = from_summary(summary(), &[input("unreached", 1, None)]).unwrap();
    assert_eq!(report.status, Status::Unmet);
    assert_eq!(report.labels[2].count, 0);
    assert_eq!(report.labels[2].status, Status::Unmet);
    let mut partial = summary();
    partial.complete = false;
    let report = from_summary(partial, &[input("retry", 1, None)]).unwrap();
    assert!(!report.complete && !report.passed());
    assert_eq!(report.status, Status::Incomplete);
    assert!(report.labels.iter().all(|r| r.status == Status::Incomplete));

    for empty in [
        Summary {
            complete: true,
            ..Summary::default()
        },
        Summary {
            complete: true,
            attempts: 4,
            filtered: 4,
            ..Summary::default()
        },
    ] {
        let report = from_summary(empty, &[input("retry", 1, None)]).unwrap();
        assert_eq!(report.status, Status::Empty);
        assert!(!report.passed());
        assert_eq!(report.json()["labels"][0]["fraction"], json!(null));
        assert!(report.labels[0].lower_bound.is_none());
        assert!(!report.text().contains("NaN"));
    }
    let mut only_inputs =
        Distribution::new(Mode::Observed, &[Requirement::path("retry", 1)]).unwrap();
    only_inputs.observe(Unit::Input, Phase::Explore, ["retry"]);
    assert_eq!(only_inputs.finish(true).unwrap().status, Status::Empty);
    let mut no_labels = Distribution::new(Mode::Observed, &[]).unwrap();
    no_labels.observe(Unit::Input, Phase::Explore, None::<&str>);
    assert_eq!(no_labels.finish(true).unwrap().status, Status::Empty);
}

#[test]
fn enumerate_all_byte_values_but_never_claim_a_prefix_is_exhaustive() {
    let rules = [
        Requirement::input("even", 128).fraction(1, 2),
        Requirement::input("zero", 1).fraction(1, 256),
    ];
    let run = |last| {
        let mut d = Distribution::new(Mode::Exhaustive, &rules).unwrap();
        for x in 0..=last {
            let labels = [(x % 2 == 0).then_some("even"), (x == 0).then_some("zero")];
            d.observe(Unit::Input, Phase::Explore, labels.into_iter().flatten());
        }
        d.finish(last == u8::MAX).unwrap()
    };
    let all = run(u8::MAX);
    assert!(all.passed());
    assert_eq!(all.mode, Mode::Exhaustive);
    assert_eq!(all.labels[0].fraction, Some((128, 256)));
    assert_eq!(all.labels[1].fraction, Some((1, 256)));
    let partial = run(u8::MAX - 1);
    assert_eq!(partial.mode, Mode::Observed);
    assert_eq!(partial.status, Status::Incomplete);
    assert!(!partial.passed());
}

#[test]
fn full_enumeration_compares_exact_inclusive_fractions_at_u64_limits() {
    let max = u64::MAX;
    let run = || Summary {
        inputs: max,
        attempts: max,
        labels: vec![("retry".into(), max - 1)],
        complete: true,
        exhaustive: true,
        ..Summary::default()
    };
    let check = |min_count, fraction| {
        from_summary(run(), &[input("retry", min_count, Some(fraction))]).unwrap()
    };
    let passed = check(max - 1, (max - 1, max));
    assert_eq!(passed.mode, Mode::Exhaustive);
    assert!(passed.passed());
    assert_eq!(passed.labels[0].lower_bound, None);
    assert_eq!(check(max, (max - 1, max)).status, Status::Unmet);
    // Both fractions round to 1.0 in binary64.
    assert_eq!(check(1, (max, max)).status, Status::Unmet);
    assert!(check(1, (max - 2, max - 1)).passed());
}

#[test]
fn impossible_totals_and_ambiguous_counts_are_refused() {
    let invalid = |s| from_summary(s, &[]).unwrap_err();
    invalid(Summary {
        attempts: 12,
        ..summary()
    });
    invalid(Summary {
        attempts: 10,
        ..summary()
    });
    invalid(Summary {
        inputs: u64::MAX,
        ..summary()
    });
    invalid(Summary {
        duplicates: u64::MAX,
        ..summary()
    });
    invalid(Summary {
        labels: vec![("retry".into(), 4)],
        ..summary()
    });
    invalid(Summary {
        labels: vec![("r".into(), 0), ("r".into(), 0)],
        ..summary()
    });
    invalid(Summary {
        labels: vec![("".into(), 0)],
        ..summary()
    });
    assert!(from_summary(summary(), &[Requirement::path("lost", 1)]).is_err());
}

#[test]
fn configuration_and_collection_are_bounded_even_if_a_caller_ignores_bad_input() {
    for name in [
        "",
        "two words",
        "line\nbreak",
        "=",
        "🙂",
        &"a".repeat(MAX_LABEL_BYTES + 1),
    ] {
        assert!(validate_label(name).is_err());
        assert!(Requirement::input(name, 1).validate().is_err());
        let mut d = Distribution::new(Mode::Observed, &[]).unwrap();
        d.observe(Unit::Input, Phase::Explore, ["ok", name]);
        d.observe(Unit::Input, Phase::Explore, ["ok"]);
        assert!(d.finish(true).is_err());
    }
    for name in ["r", "A_b-3.c", &"a".repeat(MAX_LABEL_BYTES)] {
        validate_label(name).unwrap();
    }
    for invalid in [
        input("r", 0, None),
        input("r", 0, Some((0, 1))),
        input("r", 1, Some((1, 0))),
        input("r", 1, Some((2, 1))),
    ] {
        assert!(invalid.validate().is_err());
        assert!(Distribution::new(Mode::Observed, &[invalid]).is_err());
    }
    let two = [input("r", 1, None), input("r", 2, None)];
    assert!(Distribution::new(Mode::Observed, &two).is_err());
    let names = (0..MAX_LABELS).map(|i| i.to_string()).collect::<Vec<_>>();
    let mut d = Distribution::new(Mode::Observed, &[]).unwrap();
    d.observe(Unit::Input, Phase::Explore, &names);
    d.observe(Unit::Input, Phase::Explore, &names);
    d.observe(Unit::Path, Phase::Explore, ["0"]);
    assert!(matches!(d.finish(true), Err(Error::TooManyLabels)));
    let mut d = Distribution::new(Mode::Observed, &[]).unwrap();
    d.observe(
        Unit::Path,
        Phase::Explore,
        std::iter::repeat_n("r", MAX_TAGS_PER_SAMPLE),
    );
    assert_eq!(d.finish(true).unwrap().labels[0].count, 1);
    let mut d = Distribution::new(Mode::Observed, &[]).unwrap();
    d.observe(Unit::Path, Phase::Explore, std::iter::repeat("r"));
    assert!(matches!(d.finish(true), Err(Error::TooManyTags)));
}
