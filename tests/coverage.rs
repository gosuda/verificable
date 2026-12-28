use verificable::{Error, Scope, plan, scan, verification_mode};

#[test]
fn async_generics_unsafe_and_nested_modules_are_outside_coverage() {
    for source in [
        "pub async fn one(x: u8) -> u8 { x }",
        "pub async fn one(x: u8) -> u8 { async { x }.await }",
        "pub fn one(x: u8) -> u8 { let f = async { x }; x }",
        "pub struct A { pub x: u8 } impl A { pub async fn get(&self) -> u8 { self.x } }",
        "pub fn one<T>(x: T) -> T { x }",
        "pub unsafe fn one(x: u8) -> u8 { x }",
        "pub fn one(x: u8) -> u8 { unsafe { x } }",
        "mod inner { pub fn one(x: u8) -> u8 { x } }",
        "pub fn count(x: u8) -> u8 { let mut i = 0; for _ in 0..x { i += 1; } i }",
    ] {
        assert!(
            matches!(plan(source, None), Err(Error::Input(_))),
            "{source}"
        );
        assert!(
            matches!(verification_mode(source), Err(Error::Input(_))),
            "{source}"
        );
    }
}

#[test]
fn a_sync_helper_cannot_prove_an_async_caller() {
    let mixed = "pub fn one(x: u8) -> u8 { x }
        pub async fn later(x: u8) -> u8 { one(x) }";
    let result = scan(mixed, None).unwrap();
    assert_eq!(result.scope, Scope::Partial);
    assert_eq!(result.targets.len(), 1);
    assert_eq!(result.targets[0].name, "one");
    assert!(result.excluded.iter().any(|item| item.name == "later"));
    assert!(plan(mixed, Some("later")).is_err());
    assert!(verification_mode(mixed).is_err());

    let annotated = mixed.replace("pub async", "#[hax_lib::ensures(|r| r == x)] pub async");
    assert!(plan(&annotated, None).is_err());
}
