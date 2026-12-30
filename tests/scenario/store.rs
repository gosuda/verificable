include!("../../examples/minimal_scenario.rs");

use verificable::testing::cases::ReplayError;

fn original() -> Saved {
    let found = generate().check(
        NAME,
        |input| Run::new(Store::default(), input),
        Run::observe,
    );
    assert_eq!(found.status, Status::Failed);
    assert_eq!(
        (found.seed, found.inputs, found.paths, found.steps),
        (42, 2, 2, 20)
    );
    assert_eq!(found.shrink.attempts, 0);
    found.first_failure.unwrap()
}

#[test]
fn the_packaged_example_replays_the_saved_recording() {
    main().unwrap();
}

#[test]
fn an_interrupted_case_is_neither_a_pass_nor_a_counterexample() {
    let operations = Step::numbered(vec![Get(1); Config::single().limits.steps + 1]);
    let result = minimize(
        &operations,
        WrongRead { id: 9, key: 7 },
        10,
        Store::default,
        evaluate,
        replay,
    );
    assert!(matches!(
        result,
        Err(verificable::testing::scenario::Error::Incomplete(reason)) if reason.contains("StepLimit")
    ));
}

#[test]
fn a_noisy_generated_case_keeps_the_four_essential_operations_and_their_ids() {
    let first = original();
    let bytes = first.encode().unwrap();
    let result = minimize(
        first.input(),
        *first.kind(),
        100,
        Store::default,
        evaluate,
        replay,
    )
    .unwrap();
    assert_eq!(result.stop, Stop::LocalMinimum);
    assert_eq!((result.original_len, result.reduced_len()), (10, 4));
    assert_eq!(
        result.reduced,
        [
            Step::new(2, Put(7, 100)),
            Step::new(4, Delete(7)),
            Step::new(7, Put(7, 101)),
            Step::new(9, Get(7)),
        ]
    );
    for index in 0..4 {
        let mut smaller = result.reduced.clone();
        smaller.remove(index);
        let expected = if index == 3 {
            Outcome::Rejected
        } else {
            Outcome::Passed
        };
        assert_eq!(evaluate(Store::default(), &smaller), expected);
    }

    let saved = Saved::decode(&result.recording.encode().unwrap()).unwrap();
    assert_eq!(saved.kind(), &WrongRead { id: 9, key: 7 });
    assert_eq!(saved.input(), &result.reduced);
    assert_eq!(
        saved.trace().iter().map(|d| d.chosen).collect::<Vec<_>>(),
        [2, 4, 7, 9]
    );
    assert_eq!(saved.states().len(), 6);
    let end = saved.states().last().unwrap();
    assert_eq!(end.actual.get(&7), Some(&None));
    assert_eq!(end.expected.get(&7), Some(&101));
    assert_eq!(
        replay(Store::default(), &result.reduced, &saved),
        Ok(*first.kind())
    );
    assert_eq!(first.encode().unwrap(), bytes);
    assert_eq!(
        replay(Store::default(), first.input(), &first),
        Ok(*first.kind())
    );

    let mut renumbered = result.reduced;
    renumbered[0].id = 0;
    assert_eq!(
        replay(Store::default(), &renumbered, &saved),
        Err(ReplayError::Input.to_string())
    );
}

#[test]
fn changed_observations_on_a_shorter_case_preserve_the_original_replay() {
    let first = original();
    let result = minimize(
        first.input(),
        *first.kind(),
        100,
        Store::default,
        evaluate,
        |mut store, steps, saved| {
            if steps.len() < first.input().len() {
                store.actual.insert(15, Some(0));
            }
            replay(store, steps, saved)
        },
    )
    .unwrap();
    assert_eq!(
        result.stop,
        Stop::ReplayFailed(ReplayError::States.to_string())
    );
    assert_eq!((result.accepted, result.replays), (0, 2));
    assert_eq!(&result.reduced, first.input());
    assert_eq!(
        replay(Store::default(), &result.reduced, &result.recording),
        Ok(*first.kind())
    );
}
