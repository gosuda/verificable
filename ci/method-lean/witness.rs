#[test]
fn check_observation() {
    let observed = subject::verificable_method_4163636f756e74_set(7, 9, 0);
    let expected = (7, 0, 9);
    println!("{}: actual {observed:?}, specified {expected:?}", env!("VARIANT"));
    assert_eq!(observed, match env!("VARIANT") {
        "good" => expected,
        "balance" => (7, 1, 9),
        "id" => (7, 0, 0),
        "result" => (0, 0, 9),
        _ => unreachable!(),
    });
}
