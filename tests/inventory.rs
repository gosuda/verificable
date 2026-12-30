//! Use actual Cargo and rustc evidence from small, locked, dependency-free
//! workspaces. No proof tools are needed unless the ignored test is requested.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

const CLI: &str = env!("CARGO_BIN_EXE_cargo-verificable");
const PACKAGE: &str = "[package]\nname='inventory'\nversion='0.1.0'\nedition='2024'\n";
const LOCK: &str = "version=4\n[[package]]\nname='inventory'\nversion='0.1.0'\n";
const BOUNDED: &str = "pub fn in_range(n: u8) -> bool { n <= 8 }";

fn put(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn project(lib: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        "Cargo.toml",
        &format!("{PACKAGE}[workspace]\n[features]\ndefault=['normal']\nnormal=[]\npay=[]\n"),
    );
    put(dir.path(), "Cargo.lock", LOCK);
    put(dir.path(), "src/lib.rs", lib);
    dir
}

fn run(root: &Path, args: &[&str], expected: i32) -> Value {
    let output = Command::new(CLI)
        .current_dir(root)
        .args(["verificable", "inventory", "--trusted", "--json"])
        .args(args)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected), "{args:?} {output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["exit_code"], expected);
    assert_eq!(data["scope"], "cargo-target");
    assert_eq!(data["project_verified"], false);
    if expected != 0 || !args.contains(&"--prove") {
        assert_eq!(data["verified"], false);
    }
    data
}

fn item<'a>(data: &'a Value, name: &str) -> &'a Value {
    let matches = data["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["name"] == name)
        .collect::<Vec<_>>();
    assert_eq!(matches.len(), 1, "{name}: {data}");
    matches[0]
}

#[test]
fn trust_and_valid_arguments_are_required_before_cargo() {
    let tmp = project(BOUNDED);
    for args in [
        vec![],
        vec!["--package", "--trusted"],
        vec!["--trusted", "--trusted"],
        vec!["--trusted", "--bin", "tool", "--lib"],
        vec!["--trusted", "--all-features", "--features", "pay"],
        vec!["--trusted", "--all-features", "--no-default-features"],
        vec!["--trusted", "--timeout", "1"],
        vec!["--trusted", "--target", "custom.json"],
        vec!["--trusted", "--required", "not-here.json"],
    ] {
        let output = Command::new(CLI)
            .current_dir(tmp.path())
            .env("CARGO", tmp.path().join("no-cargo"))
            .args(["inventory", "--json"])
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["inventory_complete"], false);
        assert_eq!(data["items"], json!([]));
    }
    let help = Command::new(CLI)
        .args(["inventory", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("--trusted") && help.contains("--required"));
}

#[test]
fn disabled_external_module_is_only_a_candidate_in_the_file_scan() {
    let tmp = project("#[cfg(any())]\npub mod pricing;\n");
    let root = tmp.path();
    put(root, "src/pricing.rs", BOUNDED);
    let scan = Command::new(CLI)
        .current_dir(root)
        .env("PATH", root)
        .env("CARGO", root)
        .args(["verificable", "scan", "--json", "src/pricing.rs"])
        .output()
        .unwrap();
    assert!(scan.status.success());
    let data: Value = serde_json::from_slice(&scan.stdout).unwrap();
    assert_eq!(data["scope"], "file");
    assert_eq!(data["targets"][0]["name"], "in_range");
    assert_eq!(data["verified"], false);
    let data = run(root, &[], 0);
    assert_eq!(data["inventory_complete"], true);
    assert_eq!(item(&data, "pricing::in_range")["status"], "excluded");
    assert_eq!(data["summary"]["compiled"], 0);
    assert_eq!(data["summary"]["selected"], 0);
    assert_eq!(run(root, &["--prove"], 8)["summary"]["proved"], 0);
    assert!(!root.join("target").exists());
    assert_eq!(fs::read_to_string(root.join("Cargo.lock")).unwrap(), LOCK);
}

#[test]
fn workspace_member_target_profile_and_effective_features_follow_cargo() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    put(
        root,
        "Cargo.toml",
        "[workspace]\nmembers=['pkg', 'other']\nresolver='3'\n",
    );
    put(
        root,
        "Cargo.lock",
        &format!("{LOCK}\n[[package]]\nname='other'\nversion='0.1.0'\n"),
    );
    put(
        root,
        "pkg/Cargo.toml",
        &format!(
            "{PACKAGE}\n[lib]\nname='prices'\nedition='2021'\npath='code/start.rs'\n[features]\ndefault=['normal']\nnormal=[]\npay=['extra']\nextra=[]\n"
        ),
    );
    put(
        root,
        "other/Cargo.toml",
        &PACKAGE.replace("inventory", "other"),
    );
    put(
        root,
        "other/src/lib.rs",
        "compile_error!(\"outside requested member\");",
    );
    put(
        root,
        "pkg/code/start.rs",
        r#"
        #[cfg(any(feature="normal", test))] pub mod normal;
        #[cfg(all(feature="pay", feature="extra", not(test)))] pub mod discounts;
        #[cfg(test)] mod tests { pub fn fixture(n:u8)->u8{n} }
        #[cfg(test)] mod absent;
        #[cfg(debug_assertions)] pub fn debug(n:u8)->u8{n}
        #[cfg(not(debug_assertions))] pub fn release(n:u8)->u8{n}
    "#,
    );
    put(root, "pkg/code/normal.rs", BOUNDED);
    put(
        root,
        "pkg/code/discounts/mod.rs",
        "pub mod nested { pub mod detail; }",
    );
    put(root, "pkg/code/discounts/nested/detail.rs", BOUNDED);
    put(
        root,
        "pkg/src/main.rs",
        "fn main() {}\nmod bin_only { pub fn read(n:u8)->u8{n} }",
    );
    run(root, &[], 2);
    run(root, &["--package", "inventory"], 2);
    let dev = run(root, &["--package", "inventory", "--lib"], 0);
    let b = &dev["build"];
    assert_eq!(b["package"], "inventory");
    assert_eq!(b["member"], "pkg/Cargo.toml");
    assert_eq!(b["kind"], "lib");
    assert_eq!(b["target"], "prices");
    assert_eq!(b["edition"], "2021");
    assert_eq!(b["root"], "pkg/code/start.rs");
    assert_eq!(b["features"], json!(["default", "normal"]));
    assert_eq!(b["target_triple"], b["host"]);
    assert_eq!(b["cargo_profile"]["test"], false);
    assert_eq!(item(&dev, "tests::fixture")["status"], "excluded");
    assert_eq!(item(&dev, "normal::in_range")["status"], "selected");
    assert_eq!(
        item(&dev, "discounts::nested::detail::in_range")["status"],
        "excluded"
    );
    let release = run(
        &root.join("pkg"),
        &[
            "--lib",
            "--no-default-features",
            "--features",
            "pay",
            "--release",
            "--target",
            b["host"].as_str().unwrap(),
        ],
        0,
    );
    assert_eq!(release["build"]["features"], json!(["extra", "pay"]));
    assert_eq!(release["build"]["profile"], "release");
    assert_eq!(item(&release, "normal::in_range")["status"], "excluded");
    assert_eq!(
        item(&release, "discounts::nested::detail::in_range")["status"],
        "selected"
    );
    assert_eq!(item(&release, "release")["compilation"], "compiled");
    assert_eq!(item(&release, "debug")["compilation"], "excluded");
    let bin = run(
        root,
        &[
            "--package",
            "inventory",
            "--bin",
            "inventory",
            "--all-features",
        ],
        0,
    );
    assert_eq!(bin["build"]["kind"], "bin");
    assert_eq!(bin["build"]["edition"], "2024");
    assert_eq!(
        bin["build"]["features"],
        json!(["default", "extra", "normal", "pay"])
    );
    assert_eq!(item(&bin, "main")["status"], "unsupported");
    assert_eq!(item(&bin, "bin_only::read")["status"], "selected");
    assert_eq!(bin["items"].as_array().unwrap().len(), 2);
}

#[test]
fn configured_paths_aliases_inner_cfg_and_method_owners_preserve_source_identity() {
    let src = "\u{feff}// 🦀\r\npub mod rates;\r\n#[path=\"shared file.rs\"] mod enabled;\n#[cfg(test)] #[path=\"shared file.rs\"] mod disabled;\nmod inactive;\n";
    let tmp = project(src);
    let root = tmp.path();
    put(
        root,
        "src/rates.rs",
        r#"
        #[cfg_attr(feature="pay", path="choice.rs")] pub mod chosen;
        pub mod inline {
            pub struct Debit { value:u8 }
            impl Debit { #[cfg(not(test))] pub fn read(&self)->u8{self.value} }
            pub struct Credit { value:u16 }
            impl Credit { pub fn read(&self)->u16{self.value} }
        }
    "#,
    );
    put(root, "src/rates/chosen.rs", "pub fn ordinary(x:u8)->u8{x}");
    put(root, "src/choice.rs", "pub fn alternative(x:u8)->u8{x}");
    put(root, "src/shared file.rs", BOUNDED);
    put(
        root,
        "src/inactive.rs",
        "#![cfg(any())]\npub fn internal(x:u8)->u8{x}",
    );
    let data = run(root, &["--features", "pay"], 0);
    assert_eq!(
        item(&data, "rates::chosen::alternative")["file"],
        "src/choice.rs"
    );
    assert_eq!(item(&data, "disabled::in_range")["status"], "excluded");
    assert_eq!(item(&data, "enabled::in_range")["status"], "selected");
    assert_eq!(item(&data, "inactive::internal")["status"], "excluded");
    for owner in ["Debit", "Credit"] {
        let row = item(&data, &format!("rates::inline::{owner}::read"));
        assert_eq!(row["status"], "selected", "{row}");
        assert_eq!(row["kind"], "method");
        let bytes = fs::read(root.join("src/rates.rs")).unwrap();
        let start = row["start"].as_u64().unwrap() as usize;
        let end = row["end"].as_u64().unwrap() as usize;
        let text = std::str::from_utf8(&bytes[start..end]).unwrap();
        assert!(text.contains("fn read(&self)"));
        assert_eq!(text.starts_with("#[cfg("), owner == "Debit");
    }
    let data = run(root, &[], 0);
    assert_eq!(
        item(&data, "rates::chosen::ordinary")["file"],
        "src/rates/chosen.rs"
    );
}

#[test]
fn script_cfg_drives_selection_but_generated_items_keep_the_inventory_incomplete() {
    let tmp = project(
        r#"
        #[cfg(from_build)] pub mod real;
        #[cfg(not(from_build))] mod absent;
        mod generated { include!(concat!(env!("OUT_DIR"), "/produced.rs")); }
        mod expanded {
            macro_rules! add { () => { pub fn other(n: u8) -> u8 { n } } }
            add!();
        }
        #[derive(Debug)] pub struct Printable;
    "#,
    );
    let root = tmp.path();
    put(root, "src/real.rs", BOUNDED);
    put(
        root,
        "build.rs",
        r#"
        fn main() {
            println!("cargo:rustc-check-cfg=cfg(from_build)");
            println!("cargo:rustc-cfg=from_build");
            let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            std::fs::write(out.join("produced.rs"), "pub fn made(n:u8)->u8{n}").unwrap();
            std::fs::write("only-in-copy", "marker").unwrap();
        }
    "#,
    );
    let data = run(root, &[], 8);
    assert_eq!(data["status"], "incomplete");
    assert_eq!(data["inventory_complete"], false);
    assert_eq!(data["build"]["build_script_cfg"], json!(["from_build"]));
    assert_eq!(item(&data, "real::in_range")["status"], "selected");
    assert_eq!(data["summary"]["compiled"], 1);
    let gaps = data["unresolved"].to_string();
    assert!(
        gaps.contains("include!") && gaps.contains("add!") && gaps.contains("derive-generated")
    );
    assert!(!root.join("only-in-copy").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn source_rewrites_build_failures_and_unconfirmed_cfg_never_become_evidence() {
    let tmp = project(BOUNDED);
    let root = tmp.path();
    put(
        root,
        "build.rs",
        r#"fn main() { std::fs::write("src/lib.rs", "pub fn wrong(n:u8)->u8{n}").unwrap(); }"#,
    );
    let data = run(root, &[], 3);
    assert!(data["error"].as_str().unwrap().contains("changed"));
    assert_eq!(
        fs::read_to_string(root.join("src/lib.rs")).unwrap(),
        BOUNDED
    );
    put(
        root,
        "build.rs",
        r#"fn main() { panic!("PRIVATE BUILD DIAGNOSTIC"); }"#,
    );
    let data = run(root, &[], 3);
    assert_eq!(data["inventory_complete"], false);
    assert!(!data.to_string().contains("PRIVATE"));
    put(root, "build.rs", "fn main() {}");
    put(
        root,
        ".cargo/config.toml",
        "[build]\nrustflags = ['--cfg', 'feature=\"not_a_feature\"']\n",
    );
    let data = run(root, &[], 3);
    assert_eq!(data["status"], "tool_error");
    assert_eq!(data["items"], json!([]));
}

#[test]
fn review_is_nonempty_scoped_and_never_reuses_the_original_selection_as_proof() {
    let tmp = project(
        r#"
        pub fn keep(x:u8)->u8{x}
        pub fn gone(x:u8)->u8{x}
        pub fn changed(x:u8)->u8{x}
        pub fn blocked(x:u8)->u8{x}
        #[cfg(feature="pay")] pub fn extra(x:u8)->u8{x}
    "#,
    );
    let root = tmp.path();
    let before = run(root, &["--features", "pay"], 0);
    let review = &before["review"];
    assert_eq!(review["targets"].as_array().unwrap().len(), 5);
    put(root, "required.json", &review.to_string());
    put(
        root,
        "src/lib.rs",
        r#"
        pub fn keep(x:u8)->u8{x}
        pub fn changed(x:u16)->u16{x}
        pub async fn blocked(x:u8)->u8{x}
        #[cfg(feature="pay")] pub fn extra(x:u8)->u8{x}
    "#,
    );
    let args = ["--required", "required.json"];
    let now = run(root, &args, 8);
    assert_eq!(now["required_met"], false);
    assert_eq!(
        now["required"],
        json!([
            {"name":"keep","status":"unverified"},
            {"name":"gone","status":"missing"},
            {"name":"changed","status":"changed"},
            {"name":"blocked","status":"unsupported"},
            {"name":"extra","status":"excluded"}
        ])
    );
    let mut duplicate = review.clone();
    duplicate["targets"][1] = review["targets"][0].clone();
    let mut wrong = review.clone();
    wrong["build"]["target"] = json!("renamed");
    let mut empty = review.clone();
    empty["targets"] = json!([]);
    for invalid in [duplicate, wrong, empty, before] {
        put(root, "required.json", &invalid.to_string());
        let data = run(root, &args, 2);
        assert_eq!(data["status"], "input_error");
    }
}

#[test]
fn inner_and_outer_conditions_cannot_override_disabled_ancestors() {
    let tmp = project(
        r#"
        #[cfg_attr(feature="normal", cfg(any()))]
        pub mod lost {
            #[cfg(all())] pub fn valid(n:u8)->u8{n}
        }
        mod active {
            #![cfg(not(test))]
            #[cfg_attr(test, cfg(any()))]
            pub fn valid(n:u8)->u8{n}
            #[test] fn only_in_tests() {}
        }
        #[cfg(any())] pub fn alternate(n:u16)->u16{n}
        #[cfg(all())] pub fn alternate(n:u8)->u8{n}
    "#,
    );
    let data = run(tmp.path(), &[], 0);
    assert_eq!(item(&data, "lost::valid")["status"], "excluded");
    assert_eq!(item(&data, "active::valid")["status"], "selected");
    assert_eq!(item(&data, "active::only_in_tests")["status"], "excluded");
    assert_eq!(data["summary"]["compiled"], 2);
    assert_eq!(data["summary"]["excluded"], 3);
    assert_eq!(data["review"]["targets"].as_array().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
#[ignore = "runs the installed hax, Lean, audit and kernel replay tools"]
fn replayed_methods_do_not_hide_a_missing_or_newly_unsupported_requirement() {
    let methods = r#"
        pub struct Debit { value:u8 }
        impl Debit { pub fn read(&self)->u8 { self.value } }
        pub struct Credit { value:u16 }
        impl Credit { pub fn read(&self)->u16 { self.value } }
        #[cfg(feature="pay")] pub fn extra(n:u8)->u8{n}
    "#;
    let tmp = project(&format!(
        "{methods}\npub fn gone(n:u8)->u8{{n}}\npub fn changed(n:u8)->u8{{n}}"
    ));
    let root = tmp.path();
    let original = run(root, &["--features", "pay"], 0);
    assert_eq!(original["summary"]["selected"], 5);
    put(root, "required.json", &original["review"].to_string());
    put(
        root,
        "src/lib.rs",
        &format!("{methods}\npub async fn changed(n:u8)->u8{{n}}"),
    );
    let now = run(root, &["--prove", "--required", "required.json"], 8);
    assert_eq!(now["summary"]["proved"], 2);
    assert_eq!(
        now["required"],
        json!([
            {"name":"Debit::read","status":"proved"},
            {"name":"Credit::read","status":"proved"},
            {"name":"extra","status":"excluded"},
            {"name":"gone","status":"missing"},
            {"name":"changed","status":"unsupported"}
        ])
    );
    let a = &item(&now, "Debit::read")["proof"];
    let b = &item(&now, "Credit::read")["proof"];
    assert_eq!(a["method"], "Debit.read");
    assert_eq!(b["method"], "Credit.read");
    assert_ne!(a["name"], b["name"]);
    for theorem in [a, b] {
        assert_eq!(theorem["replayed"], true);
        assert!(theorem["correspondence"]["body"].is_string());
        assert!(theorem["correspondence"]["layout"].is_string());
    }
    assert!(item(&now, "extra")["proof"].is_null());
    assert!(item(&now, "changed")["proof"].is_null());
}

#[test]
fn cargo_config_and_conditional_shadowing_affect_selection_in_the_active_module() {
    let tmp = project(
        r#"
        #[cfg(via_config)] mod local {
            #[cfg(feature="pay")] #[allow(non_camel_case_types)]
            type u8 = u16;
            pub fn read(x: u8) -> u8 { x }
        }
        #[cfg(not(via_config))] mod never;
        pub struct Counter { value: u8 }
        impl Counter {
            #[cfg(test)] test_macros!();
            #[cfg(feature="pay")] pub fn total(&self) -> u8 { self.value }
        }
    "#,
    );
    let root = tmp.path();
    let config = "[build]\nrustflags = ['--cfg', 'via_config']\n";
    put(root, ".cargo/config.toml", config);
    let data = run(root, &[], 0);
    assert_eq!(item(&data, "local::read")["status"], "selected");
    assert_eq!(item(&data, "Counter::total")["status"], "excluded");
    let data = run(root, &["--features", "pay"], 0);
    assert_eq!(item(&data, "Counter::total")["status"], "selected");
    let shadowed = item(&data, "local::read");
    assert_eq!(shadowed["status"], "unsupported");
    assert!(shadowed["reason"].as_str().unwrap().contains("shadows u8"));
    assert_eq!(
        fs::read_to_string(root.join(".cargo/config.toml")).unwrap(),
        config
    );
}

#[test]
fn unsuccessful_build_retains_required_names_without_claiming_deletion() {
    let tmp = project(BOUNDED);
    let root = tmp.path();
    let original = run(root, &[], 0);
    assert_eq!(original["build"]["rustc_inputs"], json!(["src/lib.rs"]));
    put(root, "pins.json", &original["review"].to_string());
    put(
        root,
        "src/lib.rs",
        "compile_error!(\"missing configuration\");",
    );
    let failed = run(root, &["--required", "pins.json"], 3);
    assert_eq!(failed["inventory_complete"], false);
    assert_eq!(
        failed["required"],
        json!([{"name":"in_range","status":"unresolved"}])
    );
    assert_eq!(failed["replayed"], 0);
    assert_eq!(failed["required_met"], false);
}

#[test]
fn no_lock_or_a_parent_configuration_is_not_a_reproducible_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("work");
    put(&root, "Cargo.toml", &format!("{PACKAGE}[workspace]\n"));
    put(&root, "src/lib.rs", BOUNDED);
    run(&root, &[], 2);
    assert!(!root.join("Cargo.lock").exists());
    put(&root, "Cargo.lock", LOCK);
    put(
        tmp.path(),
        ".cargo/config.toml",
        "[build]\nrustflags = ['--cfg', 'outside']\n",
    );
    let rejected = run(&root, &[], 2);
    assert!(
        rejected["error"]
            .as_str()
            .unwrap()
            .contains("settings above")
    );
    assert!(!root.join("target").exists());
}

#[test]
fn unsupported_editions_are_inventoried_without_attempting_proofs() {
    let tmp = project(BOUNDED);
    let root = tmp.path();
    put(
        root,
        "Cargo.toml",
        &format!("{}[workspace]\n", PACKAGE.replace("2024", "2018")),
    );
    let result = run(root, &["--prove"], 8);
    assert_eq!(result["summary"]["compiled"], 1);
    assert_eq!(result["summary"]["unsupported"], 1);
    assert_eq!(result["replayed"], 0);
    assert!(
        item(&result, "in_range")["reason"]
            .as_str()
            .unwrap()
            .contains("2021 or 2024")
    );
}
