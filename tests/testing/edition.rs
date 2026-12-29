//! The edition of the package decides what the tested code means.
use super::*;
use verificable::testing::Edition;

/// Before 2024, the borrow of the condition lives through the `else` branch.
const BORROW: &str = r"
use std::cell::RefCell;

pub fn pop_or_push(stack: &RefCell<Vec<u32>>, x: u32) -> u32 {
    if let Some(top) = stack.borrow_mut().pop() {
        top
    } else {
        stack.borrow_mut().push(x);
        x
    }
}
";

#[test]
fn the_command_uses_the_requested_edition() {
    let results = std::thread::scope(|scope| {
        let runs = [None, Some("2018"), Some("2021"), Some("2024")].map(|edition| {
            scope.spawn(move || {
                let edition: Vec<_> = edition.into_iter().flat_map(|e| ["--edition", e]).collect();
                let value = json(command(&["--cases", "20"]).args(&edition), BORROW);
                (value["edition"].clone(), value["exit_code"].clone(), value)
            })
        });
        runs.map(|run| run.join().unwrap())
    });
    for ((edition, code, value), expected) in
        results
            .iter()
            .zip([("2024", 6), ("2018", 7), ("2021", 7), ("2024", 6)])
    {
        assert_eq!(
            (edition, code),
            (&expected.0.into(), &expected.1.into()),
            "{value}"
        );
    }
    let failure = &target(&results[2].2, "pop_or_push")["failure"];
    assert!(
        failure["message"].as_str().unwrap().contains("borrowed"),
        "{failure}"
    );

    // The printed command repeats the failure only with the same edition.
    let text = run(
        &mut command(&["--edition", "2021", "--cases", "20"]),
        BORROW,
    );
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("replay: cargo verificable test --edition 2021 --function"),
        "{text}"
    );
    assert!(
        text.contains("\nseed=0 edition=2021 scope=file: "),
        "{text}"
    );

    for unknown in ["2015", "2022", "latest"] {
        let value = json(&mut command(&["--edition", unknown]), BORROW);
        assert_eq!(value["exit_code"], 2, "{value}");
    }
}

#[test]
fn a_registered_test_uses_the_edition_of_its_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dependency = format!(
        "[dev-dependencies]\nverificable='={}'\n",
        env!("CARGO_PKG_VERSION")
    );
    let package = |settings: &str| {
        let text = format!("[package]\nname='consumer'\nversion='0.1.0'\n{settings}\n{dependency}");
        fs::write(root.join("Cargo.toml"), text).unwrap();
        Edition::of_package(root).map_err(|e| e.to_string())
    };
    fs::create_dir_all(root.join("src/bin")).unwrap();
    fs::write(root.join("src/lib.rs"), BORROW).unwrap();
    fs::write(root.join("src/bin/tool.rs"), "fn main() {}").unwrap();
    assert_eq!(package("edition='2018'"), Ok(Edition::Rust2018));
    let inherited = "edition.workspace=true\n[workspace]\n[workspace.package]\nedition='2021'";
    assert_eq!(package(inherited), Ok(Edition::Rust2021));
    for (settings, reason) in [
        ("", "tests support 2018, 2021, 2024, not 2015"),
        (
            "edition='2024'\n[lib]\nedition='2021'",
            "its targets use 2021 and 2024",
        ),
        ("edition='nonsense'", "nonsense"),
    ] {
        let error = package(settings).unwrap_err();
        assert!(error.contains(reason), "{error}");
        let refused = init(root, &[]);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(!root.join("tests").exists());
    }

    package("edition='2021'").unwrap();
    let result = init(root, &[]);
    assert!(result.status.success(), "{result:?}");
    let said = String::from_utf8(result.stdout).unwrap();
    assert!(
        said.contains("in the edition 2021 of this package"),
        "{said}"
    );
    // The test asks again, so it follows a later change of the package.
    let test = fs::read_to_string(root.join("tests/verificable_tested.rs")).unwrap();
    assert!(
        test.contains("let edition = Edition::of_package(package)?;"),
        "{test}"
    );
    assert!(
        test.contains("seed: 0, edition, ..Tester::default()"),
        "{test}"
    );
}
