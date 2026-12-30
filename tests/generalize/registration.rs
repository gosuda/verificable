use super::*;

const TEST: &str = "tests/verificable.rs";
const SOURCE: &str = r#"pub fn count(n: u8) -> u8 { n }
#[test]
fn full() {
    let n = 8;
    assert_eq!(count(n), n);
}
"#;

fn register(root: &Path, args: &[&str]) -> String {
    let manifest = read(root, "Cargo.toml");
    put(
        root,
        "Cargo.toml",
        &format!(
            "{manifest}\n[dev-dependencies]\nverificable={{path={:?}}}\n",
            env!("CARGO_MANIFEST_DIR")
        ),
    );
    result(cli(root).arg("init").args(args).output().unwrap(), 0);
    read(root, TEST)
}

fn unchanged(root: &Path, registration: &str) {
    let out = result(cli(root).arg("update-reduced").output().unwrap(), 0);
    assert!(out.contains("No registration changes"), "{out}");
    assert_eq!(read(root, TEST), registration);
    assert_eq!(fs::read_dir(root.join("tests")).unwrap().count(), 1);
}

#[test]
fn partial_registration_holds_a_new_exclusion_and_allows_in_place_replacement() {
    let dir = package();
    let root = dir.path();
    put(root, "src/lib.rs", SOURCE);
    let registration = register(root, &[]);
    unchanged(root, &registration);
    for args in [&[][..], &["--all-tests"], &["--all-tests", "--write"]] {
        let out = generalize(root, args, 0);
        assert!(
            out.lines().any(|line| line.contains("function=full ")
                && line.contains("action=hold")
                && line.contains("registered production exclusions")),
            "{out}"
        );
        assert_eq!(read(root, "src/lib.rs"), SOURCE);
        assert!(!root.join("Cargo.lock").exists());
        unchanged(root, &registration);
    }
    let out = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(out.contains("Updated 1 file"), "{out}");
    let replaced = read(root, "src/lib.rs");
    assert!(replaced.contains("for __verificable_input in"));
    assert!(replaced.contains("assert_eq!(count(n), n)"));
    unchanged(root, &registration);
    for mode in ["--replace", "--write"] {
        let out = generalize(root, &["--all-tests", mode], 0);
        assert!(out.contains("No changes needed"), "{out}");
        assert_eq!(read(root, "src/lib.rs"), replaced);
        unchanged(root, &registration);
    }
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn a_property_already_pinned_by_init_cannot_be_removed_by_replace() {
    let dir = package();
    let root = dir.path();
    put(root, "src/lib.rs", SOURCE);
    generalize(root, &["--all-tests", "--write"], 0);
    let written = read(root, "src/lib.rs");
    let registration = register(root, &[]);
    assert!(registration.contains("verificable_generalized_full"));
    let out = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(
        out.contains("registered production exclusions") && out.contains("No changes needed"),
        "{out}"
    );
    assert!(!out.contains("action=merge"), "{out}");
    assert_eq!(read(root, "src/lib.rs"), written);
    unchanged(root, &registration);
}

#[test]
fn preserve_the_generated_test_without_reserving_its_filename() {
    let dir = package();
    let root = dir.path();
    put(root, "src/lib.rs", SOURCE);
    let registration = register(root, &[]);
    let other = "#[test] fn extra() { let n = 5; assert_eq!(shop::count(n), n); }\n";
    let modified = format!("{registration}\n{other}");
    for (contents, action) in [(modified.as_str(), "hold"), (other, "convert")] {
        put(root, TEST, contents);
        let out = generalize(root, &["--test", "verificable"], 0);
        assert!(
            out.lines().any(|line| line.contains("function=extra ")
                && line.contains(&format!("action={action}"))),
            "{out}"
        );
        assert_eq!(read(root, TEST), contents);
    }
}

#[test]
fn a_registration_only_pins_exclusions_in_its_own_source_and_scope() {
    let dir = package();
    let root = dir.path();
    let path = "src/count examples.rs";
    put(
        root,
        "src/lib.rs",
        "#[path = \"count examples.rs\"] mod counts;\n",
    );
    put(
        root,
        path,
        &format!(
            "{SOURCE}\n#[cfg(test)] mod tests {{
        #[test] fn inner() {{ let n = 2; assert_eq!(super::count(n), n); }}
    }}\n"
        ),
    );
    put(root, "src/main.rs", &format!("{SOURCE}\nfn main() {{}}\n"));
    let registration = register(root, &[path]);
    let preview = generalize(root, &[], 0);
    for (test, action) in [
        ("counts::full", "hold"),
        ("counts::tests::inner", "convert"),
        ("full", "convert"),
    ] {
        assert!(
            preview
                .lines()
                .any(|line| line.contains(&format!("function={test} "))
                    && line.contains(&format!("action={action}"))),
            "{preview}"
        );
    }
    unchanged(root, &registration);

    let selected = package();
    put(selected.path(), "src/lib.rs", SOURCE);
    let registration = register(selected.path(), &["--function", "count"]);
    let preview = generalize(selected.path(), &[], 0);
    assert!(preview.contains("action=convert"), "{preview}");
    unchanged(selected.path(), &registration);
}
