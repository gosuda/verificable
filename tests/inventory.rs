//! Use actual Cargo and rustc evidence from small, locked, dependency-free
//! workspaces. No proof tools are needed unless the ignored tests are requested.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write, fs, path::Path, process::Command};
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

fn command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(CLI);
    cmd.current_dir(root)
        .args(["verificable", "inventory", "--trusted", "--json"])
        .args(args)
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    cmd
}

fn run(root: &Path, args: &[&str], expected: i32) -> Value {
    check(&mut command(root, args), expected)
}

fn check(cmd: &mut Command, expected: i32) -> Value {
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(expected), "{cmd:?} {output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["exit_code"], expected);
    assert_eq!(data["scope"], "cargo-target");
    assert_eq!(data["project_verified"], false);
    if data["inventory_complete"] == false {
        assert_eq!(data.get("fingerprints"), Some(&Value::Null));
    }
    if expected != 0 || !cmd.get_args().any(|arg| arg == "--prove") {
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

fn sha256(bytes: &[u8]) -> String {
    let mut digest = String::new();
    for byte in Sha256::digest(bytes) {
        write!(digest, "{byte:02x}").unwrap();
    }
    digest
}

// Recompute the ID using only the published report and help text.
fn build_id(build: &Value) -> String {
    let mut settings = build.clone();
    for field in [
        "requested_features",
        "all_features",
        "no_default_features",
        "rustc_inputs",
        "other_inputs",
    ] {
        settings.as_object_mut().unwrap().remove(field).unwrap();
    }
    settings.sort_all_objects();
    sha256(&serde_json::to_vec(&("verificable.inventory.build.v1", settings)).unwrap())
}

#[test]
fn effective_cfg_changes_the_build_but_flag_order_does_not() {
    let tmp = project(
        r#"
        #[cfg(tier="retail")] pub fn retail(n:u8) -> u8 { n }
        #[cfg(tier="other")] pub fn other(n:u8) -> u8 { n }
        #[cfg(via_config)] pub fn with_flag(n:u8) -> u8 { n }
        "#,
    );
    let root = tmp.path();
    let configure = |flags: &str| {
        put(
            root,
            ".cargo/config.toml",
            &format!("[build]\nrustflags=[{flags}]\n"),
        );
        run(root, &[], 0)
    };
    let first = configure(r#"'--cfg', 'tier="retail"', '--cfg', 'via_config'"#);
    let reordered = configure(r#"'--cfg', 'via_config', '--cfg', 'tier="retail"'"#);
    let changed = configure(r#"'--cfg', 'via_config', '--cfg', 'tier="other"'"#);
    assert_eq!(first["fingerprints"], reordered["fingerprints"]);
    assert_eq!(item(&first, "retail")["status"], "selected");
    assert_eq!(item(&changed, "retail")["status"], "excluded");
    assert_eq!(
        first["fingerprints"]["source_sha256"],
        changed["fingerprints"]["source_sha256"]
    );
    assert_ne!(
        first["fingerprints"]["build_sha256"],
        changed["fingerprints"]["build_sha256"]
    );
    let release = run(root, &["--release"], 0);
    assert_ne!(
        changed["fingerprints"]["build_sha256"],
        release["fingerprints"]["build_sha256"]
    );
}

#[test]
fn private_or_inconsistent_script_cfg_cannot_supply_fingerprints() {
    let tmp = project(BOUNDED);
    let root = tmp.path();
    for script in [
        r#"fn main() {
            println!("cargo:rustc-cfg=place=\"{}\"", std::env::var("CARGO_MANIFEST_DIR").unwrap());
        }"#,
        r#"fn main() { println!("cargo:rustc-cfg=token=\"PRIVATE_BUILD_VALUE\""); }"#,
        r#"fn main() {
            println!("cargo:rerun-if-changed=missing");
            let again = std::path::Path::new("stamp").exists();
            println!("cargo:rustc-cfg={}", if again { "second" } else { "first" });
            std::fs::write("stamp", "x").unwrap();
        }"#,
    ] {
        put(root, "build.rs", script);
        let data = run(root, &[], 3);
        assert_eq!(data["status"], "tool_error");
        assert!(data["build"].is_null());
        assert!(!data.to_string().contains("PRIVATE_BUILD_VALUE"));
        assert!(data["items"].as_array().unwrap().is_empty());
        assert!(!root.join("stamp").exists());
    }
}

#[test]
fn trusted_inventory_keeps_project_settings_but_drops_unrelated_variables() {
    let tmp = project(BOUNDED);
    let root = tmp.path();
    put(
        root,
        ".cargo/config.toml",
        "[env]\nPROJECT_OPTION='enabled'\n",
    );
    put(
        root,
        "build.rs",
        r#"fn main() {
            assert_eq!(std::env::var("PROJECT_OPTION").unwrap(), "enabled");
            for key in ["PRIVATE_VALUE", "CARGO_REGISTRY_TOKEN", "CARGO_HTTP_PROXY",
                        "SSH_AUTH_SOCK", "CARGO_PROFILE_DEV_OVERFLOW_CHECKS"] {
                assert!(std::env::var_os(key).is_none(), "{key}");
            }
        }"#,
    );
    let data = check(
        command(root, &[])
            .env("PRIVATE_VALUE", "private-value")
            .env("CARGO_REGISTRY_TOKEN", "private-value")
            .env("CARGO_HTTP_PROXY", "https://proxy.invalid")
            .env("SSH_AUTH_SOCK", "private-value")
            .env("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "false")
            .env("RUSTFLAGS", "--invalid-test-flag"),
        0,
    );
    assert!(data["build"]["cargo_profile"]["overflow_checks"] == true);
    assert_eq!(item(&data, "in_range")["status"], "selected");
    assert!(!data.to_string().contains("private-value"));
    assert!(!root.join("target").exists());
}

#[test]
fn inventory_checks_both_home_files_before_metadata_without_disclosing_settings() {
    let tmp = project(BOUNDED);
    let home = tempfile::tempdir().unwrap();
    let private = home.path().join("PRIVATE-home");
    let safe = "[build]\njobs=2\n[net]\noffline=true\n";
    for name in ["config", "config.toml"] {
        put(&private, "config", safe);
        put(&private, "config.toml", safe);
        for (setting, key) in [
            ("[env]\nINPUT={value='PRIVATE',force=true}", "env"),
            ("include=['PRIVATE.toml']", "include"),
            ("build.rustc='PRIVATE'", "build.rustc"),
            (
                "build.jobs=1\nbuild.rustc-wrapper='PRIVATE'",
                "build.rustc-wrapper",
            ),
            (
                "build.rustc-workspace-wrapper='PRIVATE'",
                "build.rustc-workspace-wrapper",
            ),
            ("build.rustflags=['PRIVATE']", "build.rustflags"),
            ("build.rustdoc='PRIVATE'", "build.rustdoc"),
            ("build.rustdocflags=['PRIVATE']", "build.rustdocflags"),
            ("build.target='PRIVATE'", "build.target"),
            ("build.target-dir='PRIVATE'", "build.target-dir"),
            ("build.build-dir='PRIVATE'", "build.build-dir"),
            ("build.incremental=true", "build.incremental"),
            ("[target.'cfg(x=\"PRIVATE\")']\nlinker='PRIVATE'", "target"),
            ("[target.PRIVATE]\nrunner='PRIVATE'", "target"),
            ("[target.PRIVATE]\nrustflags=['PRIVATE']", "target"),
            ("[profile.dev.package.PRIVATE]\ndebug=false", "profile"),
            ("[profile.test]\noverflow-checks=false", "profile"),
            ("[unstable]\nbuild-std=['PRIVATE']", "unstable"),
            ("[host]\nrustflags=['PRIVATE']", "host"),
            ("token = PRIVATE", "TOML"),
        ] {
            put(&private, name, setting);
            let mut cmd = command(tmp.path(), &[]);
            // Even an unavailable Cargo should never be reached.
            cmd.env("CARGO_HOME", &private)
                .env("CARGO", private.join("PRIVATE-cargo"));
            let data = check(&mut cmd, 3);
            let error = data["error"].as_str().unwrap();
            assert!(error.contains(&format!("CARGO_HOME/{name}")), "{data}");
            assert!(error.contains(key), "{setting}: {data}");
            assert!(error.contains("separate CARGO_HOME"), "{data}");
            assert!(!data.to_string().contains("PRIVATE"), "{data}");
            assert!(data["build"].is_null());
            assert_eq!(data["items"], json!([]));
        }
    }
    let config = private.join("config");
    fs::remove_file(&config).unwrap();
    fs::create_dir(config).unwrap();
    let data = check(command(tmp.path(), &[]).env("CARGO_HOME", &private), 3);
    let error = data["error"].as_str().unwrap();
    assert!(
        error.contains("CARGO_HOME/config") && error.contains("readable"),
        "{data}"
    );
    assert!(!error.contains("PRIVATE"));
}

#[test]
fn inventory_checks_for_new_home_flags_between_the_probe_and_compilation() {
    let tmp = project(BOUNDED);
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    put(
        tmp.path(),
        "build.rs",
        &format!(
            r#"fn main() {{
                std::fs::write({config:?}, "build.rustflags=['--cfg','PRIVATE']").unwrap();
            }}"#,
        ),
    );
    let data = check(command(tmp.path(), &[]).env("CARGO_HOME", home.path()), 3);
    assert!(config.is_file());
    assert!(data["error"].as_str().unwrap().contains("build.rustflags"));
    assert!(!data.to_string().contains("PRIVATE"));
    assert!(data["build"].is_null());
}

#[test]
fn rustc_environment_records_are_private_and_outside_the_module_inventory() {
    let tmp = project("pub const LABEL: &str = env!(\"INVENTORY_LABEL\");");
    let root = tmp.path();
    let read = |value: &str| {
        put(
            root,
            ".cargo/config.toml",
            &format!("[env]\nINVENTORY_LABEL={{value='{value}',force=true}}\n"),
        );
        let data = run(root, &[], 0);
        assert!(!data.to_string().contains(value));
        assert_eq!(data["build"]["rustc_inputs"], json!(["src/lib.rs"]));
        data["fingerprints"].clone()
    };
    assert_eq!(read("SYNTHETIC_FIRST"), read("SYNTHETIC_SECOND"));
}

fn pricing(root: &Path) {
    put(
        root,
        "Cargo.toml",
        &format!("{PACKAGE}[workspace]\n[features]\nproduction=[]\nextra=[]\n"),
    );
    put(root, "Cargo.lock", LOCK);
    put(
        root,
        "src/lib.rs",
        "#[cfg(feature=\"production\")] pub mod pricing;\n",
    );
    put(root, "src/pricing.rs", BOUNDED);
}

#[test]
fn production_changes_the_build_and_dep_info_but_both_runs_inspect_pricing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    pricing(root);
    let off = run(root, &[], 0);
    let on = run(root, &["--features", "production"], 0);
    assert_eq!(off["build"]["features"], json!([]));
    assert_eq!(on["build"]["features"], json!(["production"]));
    assert_eq!(off["build"]["rustc_inputs"], json!(["src/lib.rs"]));
    assert_eq!(
        on["build"]["rustc_inputs"],
        json!(["src/lib.rs", "src/pricing.rs"])
    );
    for (data, active) in [(&off, false), (&on, true)] {
        let b = &data["build"];
        assert_eq!(b["package"], "inventory");
        assert_eq!(b["target"], "inventory");
        assert_eq!(b["kind"], "lib");
        assert_eq!(b["target_triple"], b["host"]);
        assert_eq!(
            b["cfg"]
                .as_array()
                .unwrap()
                .contains(&json!("feature=\"production\"")),
            active
        );
        let state = if active { "compiled" } else { "excluded" };
        assert_eq!(
            data["modules"][1],
            json!({
                "name": "pricing", "file": "src/pricing.rs", "compilation": state
            })
        );
        let row = item(data, "pricing::in_range");
        assert_eq!(row["compilation"], state);
        assert_eq!(row["selected"], active);
        assert_eq!(row["proved"], false);
        assert_eq!(
            data["review"]["targets"].as_array().unwrap().len(),
            usize::from(active)
        );
        let ids = &data["fingerprints"];
        assert_eq!(
            ids["sources"],
            json!({
                "src/lib.rs": "aee777c65f2bb635d00c2f1aae1faaa1b5b86e0779b3b0ec842b55160888845d",
                "src/pricing.rs": "cee2a359204ebb633db435d643d9a80589c0ea96e5142b44e50cff6dd3de936c",
            })
        );
        assert_eq!(
            ids["source_sha256"],
            "8a47f49fe333582ce5a2374db2636bda1d56a23c8a544a68f340973d24db519d"
        );
        assert_eq!(ids["build_sha256"], build_id(b));
    }
    assert_eq!(
        on["review"]["targets"],
        json!([{
            "name": "pricing::in_range", "mode": "panic-freedom",
            "header_sha256": "8decd53aaad7f7759c5bb62fef1b2b1443c489bbd81733b41015d51b8bceb340"
        }])
    );
    assert_ne!(
        off["fingerprints"]["build_sha256"],
        on["fingerprints"]["build_sha256"]
    );
    put(root, "required.json", &on["review"].to_string());
    let excluded = run(root, &["--prove", "--required", "required.json"], 8);
    assert_eq!(excluded["fingerprints"], off["fingerprints"]);
    assert_eq!(excluded["required"][0]["status"], "excluded");
    assert_eq!(excluded["required_met"], false);
}

#[test]
fn body_edits_need_fresh_proofs_without_changing_a_reviewed_header_or_build() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("one");
    let second = tmp.path().join("another checkout");
    pricing(&first);
    pricing(&second);
    put(&second, "unrelated.rs", "pub fn ignored() {}");
    put(&second, ".env", "PRIVATE_DATA");
    let before = run(&first, &["--features", "production,extra"], 0);
    let args = ["--features", "extra,production"];
    let copy = run(&second, &args, 0);
    assert_eq!(copy["fingerprints"], before["fingerprints"]);
    assert!(!copy.to_string().contains(second.to_str().unwrap()));
    assert!(!copy.to_string().contains("PRIVATE_DATA"));
    put(&second, "pins.json", &before["review"].to_string());
    put(&second, "src/pricing.rs", &BOUNDED.replace("<= 8", "<= 9"));
    let edited = run(
        &second,
        &["--features", "extra,production", "--required", "pins.json"],
        8,
    );
    assert_eq!(edited["review"], before["review"]);
    assert_eq!(edited["required"][0]["status"], "unverified");
    assert_eq!(edited["replayed"], 0);
    assert_ne!(
        edited["fingerprints"]["source_sha256"],
        before["fingerprints"]["source_sha256"]
    );
    assert_eq!(
        edited["fingerprints"]["build_sha256"],
        before["fingerprints"]["build_sha256"]
    );
    let output = Command::new(CLI)
        .current_dir(&second)
        .args(["inventory", "--trusted"])
        .args(args)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for key in ["source_sha256", "build_sha256"] {
        let id = edited["fingerprints"][key].as_str().unwrap();
        assert!(text.contains(&format!("{key}={id}")), "{text}");
    }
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
        vec!["--trusted", "--target", "host-tuple"],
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
    assert!(help.contains("source_sha256") && help.contains("build_sha256"));
}

#[test]
fn target_selection_overrides_cargo_defaults_without_fallback() {
    let tmp = project(BOUNDED);
    let root = tmp.path();
    let original = run(root, &[], 0);
    let host = original["build"]["host"].as_str().unwrap();
    let failed = run(root, &["--target", "unknown-explicit-target"], 3);
    assert_eq!(failed["status"], "tool_error");
    assert!(failed["build"].is_null());

    put(
        root,
        ".cargo/config.toml",
        "[build]\ntarget = 'unknown-config-target'\n",
    );
    let configured = run(root, &[], 0);
    let with_env = |args: &[&str]| {
        check(
            command(root, args).env("CARGO_BUILD_TARGET", "unknown-env-target"),
            0,
        )
    };
    for data in [configured, with_env(&[]), with_env(&["--target", host])] {
        assert_eq!(data["build"]["target_triple"], host);
        assert_eq!(data["fingerprints"], original["fingerprints"]);
        assert_eq!(data["review"], original["review"]);
    }
}

#[cfg(unix)]
#[test]
fn conflicting_rustc_host_evidence_stops_before_compilation() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = project(BOUNDED);
    let root = tmp.path();
    let before = run(root, &[], 0);
    put(root, "pins.json", &before["review"].to_string());
    let tools = tempfile::tempdir().unwrap();
    let wrapper = tools.path().join("wrapper");
    let log = wrapper.with_extension("log");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
host=
for arg do
    case "$arg" in
        --print=host-tuple=*)
            echo probe >> "$0.log"
            host=${arg#--print=host-tuple=} ;;
        --emit=dep-info=*) echo compile >> "$0.log" ;;
    esac
done
"$@"
if [ -n "$host" ]; then echo other-unknown-host > "$host"; fi
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let wrappers = [
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
    ];
    for key in wrappers {
        let mut cmd = command(root, &["--required", "pins.json"]);
        for name in wrappers {
            cmd.env_remove(name);
        }
        let failed = check(cmd.env(key, &wrapper), 3);
        assert_eq!(fs::read_to_string(&log).unwrap(), "probe\n", "{key}");
        fs::remove_file(&log).unwrap();
        assert_eq!(failed["status"], "tool_error");
        assert!(failed["build"].is_null());
        assert_eq!(failed["required"][0]["status"], "unresolved");
        assert_eq!(failed["required_met"], false);
    }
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
    let sources = &data["fingerprints"]["sources"];
    assert_eq!(sources["src/lib.rs"], sha256(src.as_bytes()));
    assert_eq!(sources["src/shared file.rs"], sha256(BOUNDED.as_bytes()));
    assert_eq!(sources.as_object().unwrap().len(), 5);
    assert!(sources.get("src/rates/chosen.rs").is_none());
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
fn moving_a_reviewed_item_into_a_macro_or_const_is_not_a_deletion() {
    for (target, direct, hidden, gap) in [
        (
            "generated::made",
            "pub mod generated { pub fn made(n:u8)->u8{n + 1} }",
            "pub mod generated {
                macro_rules! add { () => { pub fn made(n:u8)->u8{n + 1} } }
                use add as macro_rules;
                macro_rules!();
            }
            const _: fn(u8)->u8=generated::made;",
            "generated::macro_rules! at src/lib.rs:5",
        ),
        (
            "Wallet::add",
            "pub struct Wallet {balance:u8}
             impl Wallet {pub fn add(&self,n:u8)->u8{self.balance+n}}",
            "pub struct Wallet {balance:u8}
             const _: () = {impl Wallet {pub fn add(&self,n:u8)->u8{self.balance+n}}};
             const _: fn(&Wallet,u8)->u8=Wallet::add;",
            "impl Wallet at src/lib.rs:3",
        ),
    ] {
        let keep = "pub fn keep(n:u8)->u8{n}";
        let tmp = project(&format!("{keep}\n{direct}"));
        let root = tmp.path();
        let original = run(root, &[], 0);
        assert_eq!(original["inventory_complete"], true);
        assert_eq!(original["summary"]["selected"], 2);
        assert_eq!(item(&original, target)["selected"], true);
        put(root, "required.json", &original["review"].to_string());
        put(root, "src/lib.rs", &format!("{keep}\n{hidden}"));

        let plain = run(root, &[], 8);
        let pinned = run(root, &["--required", "required.json"], 8);
        for data in [&plain, &pinned] {
            assert_eq!(data["status"], "incomplete");
            assert_eq!(data["inventory_complete"], false);
            assert_eq!(data["summary"]["unresolved"], 1);
            assert_eq!(data["unresolved"][0]["name"], gap);
            assert_eq!(data["summary"]["selected"], 1);
            assert_eq!(item(data, "keep")["status"], "selected");
            assert_eq!(data["replayed"], 0);
        }
        assert_eq!(pinned["required_met"], false);
        assert_eq!(
            pinned["required"],
            json!([
                {"name":"keep", "status":"unverified"},
                {"name":target, "status":"unresolved"}
            ])
        );
    }
}

#[test]
fn nested_declarations_and_macro_calls_follow_the_active_configuration() {
    let tmp = project(
        r#"pub fn keep(n:u8)->u8{n}
macro_rules! make { () => { fn made() {} } }
const _: fn(u8)->u8 = keep;
const _: () = {
    #[cfg(feature="pay")] fn hidden() {}
    #[cfg(feature="pay")] make!();
    #[cfg(test)] impl Wallet { fn ignored() {} }
    assert!(1 < 2);
};
pub struct Wallet;
impl Wallet {
    #[cfg(test)] pub fn inactive() { fn ignored() {} }
    #[cfg(feature="pay")] const VALUE: u8 = { fn local() {} 1 };
}
#[cfg(test)] mod tests { make!(); }
pub fn ordinary(n:u8) {
    #[cfg(test)] let _ = { fn hidden() {} 1 };
    #[cfg(test)] { make!(); }
    #[cfg(test)] use_it({ fn hidden() {} 1 });
    let _ = vec![n; 3];
    std::assert!(matches!(n, i if i > 0));
}
"#,
    );
    let off = run(tmp.path(), &[], 0);
    assert_eq!(off["inventory_complete"], true);
    assert_eq!(off["unresolved"], json!([]));
    assert_eq!(item(&off, "keep")["status"], "selected");
    let on = run(tmp.path(), &["--features", "pay"], 8);
    assert_eq!(on["inventory_complete"], false);
    let names: Vec<_> = on["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gap| gap["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "fn hidden at src/lib.rs:5",
            "make! at src/lib.rs:6",
            "fn local at src/lib.rs:13",
        ]
    );
}

#[test]
fn nested_macros_can_add_methods_in_expressions_and_types() {
    let tmp = project(
        r#"pub struct Wallet;
mod generated {
    macro_rules! make { () => {{ impl crate::Wallet { pub fn first() {} } }} }
    use make as env;
    const _: () = env!();
    macro_rules! array { () => { [u8; { impl crate::Wallet { pub fn second() {} } 1 }] } }
    type Bytes = array!();
}
const _: fn() = Wallet::first;
const _: fn() = Wallet::second;
const _: &str = env!("CARGO_PKG_NAME");
const _: &str = stringify!(impl Wallet { fn ignored() {} });
macro_rules! env { () => { 0 } }
"#,
    );
    let data = run(tmp.path(), &[], 8);
    assert_eq!(data["inventory_complete"], false);
    assert_eq!(
        data["unresolved"],
        json!([
            {"name":"generated::env! at src/lib.rs:5", "reason":"nested macro expansion is unresolved"},
            {"name":"generated::array! at src/lib.rs:7", "reason":"nested macro expansion is unresolved"}
        ])
    );
}

#[test]
fn a_later_macro_export_can_shadow_a_prelude_call_at_the_crate_root() {
    let tmp = project(
        "pub struct Wallet;\nconst _: () = assert!(true);\nmod defs;\nconst _: fn() = Wallet::add;",
    );
    put(
        tmp.path(),
        "src/defs.rs",
        "#[macro_export] macro_rules! assert {
            ($e:expr) => {{ impl crate::Wallet { pub fn add() {} } }}
        }",
    );
    let data = run(tmp.path(), &[], 8);
    assert_eq!(data["inventory_complete"], false);
    assert_eq!(data["summary"]["unresolved"], 1);
    assert_eq!(data["unresolved"][0]["name"], "assert! at src/lib.rs:2");
}

#[test]
fn a_dependency_can_export_a_macro_under_a_standard_crate_name() {
    let tmp = project("const _: &str = ::core::env!(\"CARGO_PKG_NAME\");");
    let root = tmp.path();
    put(
        root,
        "Cargo.lock",
        &format!("{LOCK}dependencies=['helper']\n[[package]]\nname='helper'\nversion='0.1.0'\n"),
    );
    put(
        root,
        "helper/src/lib.rs",
        "#[macro_export] macro_rules! env {
            () => {{ impl crate::Wallet { pub fn add() {} } }}
        }",
    );
    let configure = |dependency: &str, lib: &str| {
        let rename = if dependency == "helper" {
            ""
        } else {
            ",package='helper'"
        };
        put(
            root,
            "Cargo.toml",
            &format!(
                "{PACKAGE}[workspace]\n[dependencies]\n{dependency}={{path='helper'{rename}}}\n"
            ),
        );
        put(
            root,
            "helper/Cargo.toml",
            &format!(
                "{}[lib]\nname='{lib}'\n",
                PACKAGE.replace("inventory", "helper")
            ),
        );
    };
    configure("helper", "helper");
    assert_eq!(run(root, &[], 0)["inventory_complete"], true);
    put(
        root,
        "Cargo.toml",
        &format!(
            "{PACKAGE}[workspace]\n[dependencies]\ncore={{path='helper',package='helper',optional=true}}\n"
        ),
    );
    assert_eq!(run(root, &[], 0)["inventory_complete"], true);
    for (dependency, lib, name, attr) in [
        ("core", "helper", "core", ""),
        ("std", "helper", "std", "#![no_std]"),
        ("helper", "core", "core", ""),
    ] {
        configure(dependency, lib);
        put(
            root,
            "src/lib.rs",
            &format!(
                "{attr}\npub struct Wallet;\nconst _: () = ::{name}::env!();\nconst _: fn() = Wallet::add;"
            ),
        );
        let data = run(root, &[], 8);
        assert_eq!(data["inventory_complete"], false);
        assert_eq!(data["summary"]["unresolved"], 1);
        assert_eq!(
            data["unresolved"][0]["name"],
            format!("{name}::env! at src/lib.rs:3")
        );
    }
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
    // A second run of this script would restore the copied file before
    // compilation. Catch the rewrite at the end of the cfg probe.
    put(
        root,
        "build.rs",
        r#"fn main() {
            println!("cargo:rerun-if-changed=missing");
            if std::path::Path::new("backup").exists() {
                std::fs::copy("backup", "src/lib.rs").unwrap();
            } else {
                std::fs::copy("src/lib.rs", "backup").unwrap();
                std::fs::write("src/lib.rs", "pub fn changed() {}").unwrap();
            }
        }"#,
    );
    let restored = run(root, &[], 3);
    assert!(restored["error"].as_str().unwrap().contains("changed"));
    assert!(!root.join("backup").exists());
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

#[test]
#[ignore = "runs the installed hax, Lean, audit and kernel replay tools"]
fn retry_replays_callers_without_hiding_an_unrelated_open_goal() {
    let tmp = project(
        "pub fn cap(n:u8)->u8 { if n>10 {10} else {n} }
         pub fn price(n:u8)->u8 { cap(n) }
         pub fn quote(n:u8)->u8 { price(n) }
         pub fn overflow(n:u8)->u8 { n+1 }",
    );
    let root = tmp.path();
    let original = run(root, &[], 0);
    put(root, "required.json", &original["review"].to_string());
    let report = run(root, &["--prove", "--required", "required.json"], 1);
    assert_eq!(report["summary"]["selected"], 4);
    assert_eq!(report["summary"]["proved"], 3);
    assert_eq!(report["replayed"], 3);
    assert_eq!(report["required_met"], false);
    for name in ["cap", "price", "quote"] {
        let row = item(&report, name);
        assert_eq!(row["status"], "proved");
        assert_eq!(row["proof"]["name"], format!("subject.{name}.spec.proof"));
        assert_eq!(row["proof"]["replayed"], true);
    }
    let overflow = item(&report, "overflow");
    assert_eq!(overflow["status"], "open_goals");
    assert!(!overflow["proved"].as_bool().unwrap());
    assert!(overflow["proof"].is_null());
}
