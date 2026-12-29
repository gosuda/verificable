use super::*;

// Two alternative first moves share a forced last move. The snapshots are
// opaque to the adapter and the labels are deliberately in reverse order.
fn table() -> Value {
    json!([
        ["z", "a"],
        [
            ["start", false, false, ["a", "z"], [1, 2]],
            ["left", false, false, ["a"], [null, 3]],
            ["right", false, false, ["a"], [null, 4]],
            ["good", true, false, [], [null, null]],
            ["bad", true, true, [], [null, null]]
        ]
    ])
}

fn load(table: Value) -> Result<Graph, Error> {
    Graph::from_export(b"rules", b"42", &table.to_string())
}

#[test]
fn the_scheduler_explores_the_supplied_edges_and_replays_every_state() {
    let graph = load(table()).unwrap();
    let paths = graph.explore().unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].choices(), ["a", "a"]);
    assert_eq!(paths[0].states(), ["start", "right", "bad"]);
    assert!(paths[0].failed());
    assert_eq!(paths[1].choices(), ["z", "a"]);
    assert_eq!(paths[1].states(), ["start", "left", "good"]);
    assert!(!paths[1].failed());
    for path in paths {
        assert_eq!(load(table()).unwrap().replay(&path.encode()).unwrap(), path);
    }
    let mut cursor = graph.start();
    assert_eq!(cursor.step("unknown"), Err(Failure::Disabled));
    assert_eq!(cursor.snapshot(), "start");
    let run = super::super::run(&mut cursor, 0, 1);
    assert_eq!(run.outcome, Outcome::StepLimit);
    assert!(matches!(cursor.record(&run), Err(Error::Incomplete)));
}

#[test]
fn source_input_and_even_unvisited_edges_are_bound_to_a_recording() {
    let record = load(table()).unwrap().explore().unwrap()[0].encode();
    let mut other = table();
    other[1][1][3] = json!(["z"]);
    other[1][1][4] = json!([3, null]);
    for graph in [
        Graph::from_export(b"rules ", b"42", &table().to_string()),
        Graph::from_export(b"rules", b"042", &table().to_string()),
        load(other),
    ] {
        assert!(matches!(graph.unwrap().replay(&record), Err(Error::Stale)));
    }
}

#[test]
fn replay_rejects_changed_choices_states_endpoints_and_outcomes() {
    let graph = load(table()).unwrap();
    let record = graph.explore().unwrap()[0].encode();
    let reject = |edit: fn(&mut Value)| {
        let mut value: Value = serde_json::from_str(&record).unwrap();
        edit(&mut value[1]);
        assert!(matches!(
            graph.replay(&value.to_string()),
            Err(Error::Diverged)
        ));
    };
    reject(|v| v[0][0][0] = json!(["a"]));
    reject(|v| v[0][1][1] = json!("z"));
    reject(|v| v[0][0][1] = json!("z"));
    reject(|v| v[0] = json!([[["a", "z"], "a"]]));
    reject(|v| v[0].as_array_mut().unwrap().push(json!([["a"], "a"])));
    reject(|v| v[1][0] = json!("wrong start"));
    reject(|v| v[1][1] = json!("left"));
    reject(|v| v[1][2] = json!("good"));
    reject(|v| v[2] = json!(false));
    assert!(matches!(graph.replay("[]"), Err(Error::Json(_))));
}

#[test]
fn malformed_or_open_tables_cannot_become_passing_models() {
    let reject = |edit: fn(&mut Value)| {
        let mut value = table();
        edit(&mut value);
        assert!(matches!(load(value), Err(Error::Graph(_))));
    };
    reject(|v| v[0][0] = json!("a"));
    reject(|v| v[0][0] = json!(""));
    reject(|v| v[1] = json!([]));
    reject(|v| v[1][2][0] = json!("left"));
    reject(|v| v[1][0][4] = json!([1]));
    reject(|v| v[1][0][4] = json!([1, 2, null]));
    reject(|v| v[1][0][4][0] = json!(null));
    reject(|v| v[1][0][4][0] = json!(5));
    reject(|v| v[1][0][4][0] = json!(2));
    reject(|v| v[1][0][3] = json!(["a", "a", "z"]));
    reject(|v| v[1][0][1] = json!(true));
    reject(|v| v[1][3][1] = json!(false));
    reject(|v| v[1][2][2] = json!(true));
    assert!(load(json!([[], [["bad", true, true, [], []]]])).is_err());
    assert!(load(json!([["x"], [["zero", false, false, ["x"], [-1]]]])).is_err());
}

#[test]
fn cycles_and_sampled_searches_never_return_a_complete_path_set() {
    let cycle = load(json!([["x"], [["loop", false, false, ["x"], [0]]]])).unwrap();
    assert!(matches!(cycle.explore(), Err(Error::Incomplete)));
    let mut rows: Vec<_> = (0..13)
        .map(|n| json!([n.to_string(), false, false, ["a", "b"], [n + 1, n + 1]]))
        .collect();
    rows.push(json!(["done", true, false, [], [null, null]]));
    let sampled = load(json!([["a", "b"], rows])).unwrap();
    assert!(matches!(sampled.explore(), Err(Error::Incomplete)));
}
