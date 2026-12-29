use super::*;

#[test]
fn empty_batches_and_incomplete_network_searches_do_not_pass() {
    assert!(plans(&Cases::fixed(Vec::new()).prepare()).is_err());
    let batch = Cases::fixed(FIXED)
        .with(Config {
            max_paths: 1,
            ..Config::default()
        })
        .prepare();
    assert!(plans(&batch).is_err());
    for (paths, samples, steps, why) in [
        (0, 0, 32, "no_path_budget"),
        (1, 2, 32, "samples=2"),
        (8, 2, 1, "step_limit"),
    ] {
        let plan = Plan {
            input: &FIXED[0],
            seed: 6,
            limits: Limits {
                paths,
                samples,
                steps,
            },
        };
        assert!(network_path(plan).unwrap_err().to_string().contains(why));
        if steps == 1 {
            let result = network::explore(*plan.input, plan.seed, plan.limits).unwrap();
            let stopped = &result["record"];
            network::replay(*plan.input, stopped).unwrap();
            assert!(record::check_network(plan, stopped).is_err());
        }
    }
}

#[test]
fn a_matching_network_trace_still_needs_the_outer_plan() {
    let plan = Plan {
        input: &FIXED[0],
        seed: 6,
        limits: LIMITS,
    };
    let path = network_path(plan).unwrap();
    for (key, value) in [("seed", json!(0)), ("step_limit", json!(31))] {
        let mut changed = path.clone();
        changed[key] = value;
        network::replay(*plan.input, &changed).unwrap();
        assert!(record::check_network(plan, &changed).is_err());
    }
}

#[test]
#[ignore = "requires rustc and Lean 4.36.0"]
fn original_and_reduced_failures_replay_their_own_inputs_and_observations() -> Result<()> {
    let mut programs = compile()?;
    let saved = run(&mut programs)?;
    let data: Value = serde_json::from_slice(&serde_json::to_vec(&saved)?)?;
    let records = &data["records"];
    assert_eq!(records["original"]["input"], json!(vec![u64::MAX; 3]));
    assert_eq!(
        records["original"]["split"]["approved"],
        "36893488147419103230"
    );
    assert_eq!(records["shrunk"]["input"], json!([1, 1, 1]));
    assert_eq!(records["shrunk"]["split"]["approved"], "2");
    record::replay(&mut programs, &data)?;
    for pointer in ["/limits/paths", "/seed", "/records/shrunk/input/0"] {
        let mut changed = data.clone();
        *changed.pointer_mut(pointer).unwrap() = json!(42);
        assert!(record::replay(&mut programs, &changed).is_err());
    }
    // Recompute the checksum so the actual model comparisons have to reject these.
    for (pointer, value) in [
        ("/fixed/network/input/0", json!(9000)),
        ("/fixed/mutex/states/1/1", json!([false, null])),
        ("/fixed/mutex/trace/0/0", json!([[0, 0]])),
        ("/fixed/mutex/failed", json!(true)),
    ] {
        let mut changed = records.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert!(record::replay(&mut programs, &record::envelope(changed)).is_err());
    }
    Ok(())
}
