//! Without FILE the same tests run on the sources of a Cargo project.
use super::*;

const GOOD: &str = "pub fn size(data: &[u8]) -> usize { data.len() }";
const BAD: &str = "pub fn size(data: &[u8]) -> usize { data[0] as usize }";
const PROOF: &str = "pub fn half(x: u8) -> u8 { x / 2 }";

fn write(root: &Path, name: &str, contents: impl AsRef<[u8]>) {
    let file = root.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
}

fn package(dir: &Path, name: &str, settings: &str) {
    let manifest = format!("[package]\nname='{name}'\nversion='0.1.0'\n{settings}\n");
    write(dir, "Cargo.toml", manifest);
}

fn project(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), "sample", "edition='2021'");
    write(dir.path(), "src/lib.rs", source);
    dir
}

fn results(dir: &Path, args: &[&str], code: i32) -> Value {
    let output = command(args)
        .current_dir(dir)
        .arg("--json")
        .output()
        .unwrap();
    let value: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(value["exit_code"], code, "{value}");
    assert_eq!(value["scope"], "project", "{value}");
    assert_eq!(value["verified"], code == 0, "{value}");
    assert!(value["files"].is_array(), "{value}");
    value
}

fn file<'a>(result: &'a Value, path: &str) -> &'a Value {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == path)
        .unwrap_or_else(|| panic!("no {path} in {result}"))
}

#[test]
fn tokio_must_mean_the_registry_crate_in_the_package_that_calls_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers=['ordinary', 'shadow']\nexclude=['other']\nresolver='3'",
    );
    write(
        root,
        "other/src/lib.rs",
        "compile_error!(\"must never build\");",
    );
    package(&root.join("other"), "other", "edition='2024'");
    package(
        &root.join("ordinary"),
        "ordinary",
        "edition='2024'\n[dependencies]\ntokio={version='1', features=['rt']}",
    );
    package(
        &root.join("shadow"),
        "shadow",
        "edition='2024'\n[dependencies]\ntokio={package='other', path='../other'}",
    );
    let echo = r"
use tokio as runtime;
#[hax_lib::ensures(|r| r == x)]
pub async fn echo(x: bool) -> bool { runtime::spawn(async move { x }).await.unwrap() }
";
    write(
        root,
        "ordinary/src/helper.rs",
        "pub const VALUE: bool = true;",
    );
    write(
        root,
        "ordinary/src/lib.rs",
        format!(
            "{echo}
mod helper;
pub async fn outside() -> bool {{ tokio::spawn(async {{ helper::VALUE }}).await.unwrap() }}"
        ),
    );
    write(root, "shadow/src/lib.rs", "pub mod calls;");
    write(
        root,
        "shadow/src/calls.rs",
        format!(
            "{echo}
pub async fn plain(tokio: bool) -> bool {{ tokio }}
pub async fn modeled() {{ tokio::task::yield_now().await; }}"
        ),
    );
    let report = results(root, &["--prove"], 8);
    let normal = target(file(&report, "ordinary/src/lib.rs"), "echo");
    assert_eq!(normal["status"], "tested", "{normal}");
    assert_eq!(normal["methods"][0]["inputs"], 2);
    let outside = target(file(&report, "ordinary/src/lib.rs"), "outside");
    assert_eq!(outside["status"], "unsupported", "{outside}");
    let reason = outside["reason"].as_str().unwrap();
    assert!(
        reason.contains("module outside") && reason.contains("dst_test!"),
        "{outside}"
    );
    let shadow = file(&report, "shadow/src/calls.rs");
    assert_eq!(target(shadow, "plain")["status"], "tested", "{shadow}");
    for name in ["modeled", "echo"] {
        let call = target(shadow, name);
        assert_eq!(call["status"], "unsupported", "{call}");
        let reason = call["reason"].as_str().unwrap();
        assert!(reason.contains("Cargo binds `tokio`") && reason.contains("dst_test!"));
    }
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn crate_roots_share_a_module_and_skip_unrelated_files() {
    let dir = project(
        "pub mod part;\n#[cfg(test)] mod checks;\n#[cfg(test)] mod unit { fn bad() { panic!() } }",
    );
    let root = dir.path();
    write(root, "src/main.rs", "mod part; mod internal; fn main() {}");
    write(
        root,
        "src/internal.rs",
        "#![cfg(test)]\nfn bad() { panic!() }",
    );
    write(root, "src/part.rs", GOOD);
    for path in [
        "tests/t.rs",
        "examples/e.rs",
        "benches/b.rs",
        "build.rs",
        "src/unused.rs",
        "src/checks.rs",
    ] {
        write(root, path, BAD);
    }
    let result = results(
        root,
        &[
            "--cases",
            "19",
            "--miri-cases",
            "3",
            "--seed",
            "17",
            "--verbose",
            "--no-cache",
        ],
        6,
    );
    assert_eq!(result["status"], "tested");
    assert_eq!(result["seed"], 17);
    assert_eq!(result["files"].as_array().unwrap().len(), 3, "{result}");
    assert_eq!(file(&result, "src/lib.rs")["status"], "empty");
    let part = file(&result, "src/part.rs");
    assert_eq!(part["edition"], "2021");
    assert_eq!(target(part, "size")["methods"][0]["inputs"], 19);
    assert_eq!(
        target(file(&result, "src/main.rs"), "main")["status"],
        "tested"
    );
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn registered_tests_and_project_discovery_agree_on_target_editions() {
    use verificable::testing::Edition;

    let dir = project(GOOD);
    let root = dir.path();
    write(root, "examples/demo.rs", format!("{BAD}\nfn main() {{}}"));
    for year in ["2024", "2018"] {
        let settings = format!("edition='2024'\n[[example]]\nname='demo'\nedition='{year}'");
        package(root, "sample", &settings);
        let result = results(root, &["--cases", "4"], 6);
        assert_eq!(result["files"].as_array().unwrap().len(), 1, "{result}");
        assert_eq!(file(&result, "src/lib.rs")["edition"], "2024");
        assert_eq!(Edition::of_package(root).unwrap(), Edition::Rust2024);
    }

    // Unlike the example, the library is a source the project actually tests.
    package(root, "sample", "edition='2024'\n[lib]\nedition='2018'");
    let result = results(root, &[], 2);
    assert_eq!(result["status"], "input_error");
    let error = Edition::of_package(root).unwrap_err().to_string();
    assert!(error.contains("its targets use 2018 and 2024"), "{error}");
}

#[test]
fn files_follow_rust_module_directories_and_explicit_paths() {
    let dir = project("mod outer; mod r#type; #[path=\"alias.rs\"] mod different;");
    let root = dir.path();
    write(
        root,
        "src/outer.rs",
        r#"
        mod nested { pub mod part; }
        mod folder;
        #[path="elsewhere.rs"] mod named;
        #[path="here"] mod inline { mod more; }
    "#,
    );
    write(root, "src/outer/folder/mod.rs", "mod child;");
    write(root, "src/alias.rs", "mod sibling;");
    let files = [
        "src/outer/nested/part.rs",
        "src/outer/folder/child.rs",
        "src/elsewhere.rs",
        "src/here/more.rs",
        "src/type.rs",
        "src/sibling.rs",
    ];
    for path in files {
        write(root, path, PROOF);
    }
    let result = results(root, &[], 8);
    assert_eq!(result["files"].as_array().unwrap().len(), 10, "{result}");
    for path in files {
        assert_eq!(
            target(file(&result, path), "half")["status"],
            "proof_required"
        );
    }
    for path in [
        "src/lib.rs",
        "src/outer.rs",
        "src/alias.rs",
        "src/outer/folder/mod.rs",
    ] {
        assert_eq!(file(&result, path)["status"], "empty", "{result}");
    }
}

#[test]
fn virtual_roots_use_default_members_and_subdirectories_select_their_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "Cargo.toml",
        r#"
        [workspace]
        resolver="2"
        members=["lib", "tool", "extra"]
        default-members=["lib", "tool"]
        [workspace.package]
        edition="2018"
    "#,
    );
    package(
        &root.join("lib"),
        "library",
        "edition.workspace=true\n[lib]\npath='custom.rs'\nproc-macro=true",
    );
    write(root, "lib/custom.rs", PROOF);
    package(
        &root.join("tool"),
        "tool",
        "edition='2024'\n[[bin]]\nname='app'\npath='code/entry.rs'",
    );
    write(root, "tool/code/entry.rs", PROOF);
    package(&root.join("extra"), "extra", "edition='2021'");
    write(root, "extra/src/lib.rs", BAD);
    let result = results(root, &[], 8);
    assert_eq!(result["files"].as_array().unwrap().len(), 2);
    assert_eq!(file(&result, "lib/custom.rs")["edition"], "2018");
    assert_eq!(file(&result, "tool/code/entry.rs")["edition"], "2024");
    let nested = results(&root.join("extra/src"), &[], 7);
    assert_eq!(nested["files"].as_array().unwrap().len(), 1);
    assert_eq!(target(file(&nested, "lib.rs"), "size")["status"], "failed");
}

#[test]
fn a_package_root_follows_cargos_default_members_but_a_file_stays_local() {
    let dir = project(GOOD);
    let root = dir.path();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let workspace = format!("{manifest}\n[workspace]\nresolver='2'\nmembers=['nested']\n");
    package(&root.join("nested"), "member", "edition='2024'");
    write(root, "nested/src/lib.rs", BAD);
    write(root, "Cargo.toml", &workspace);
    let default = results(root, &[], 6);
    assert_eq!(default["files"].as_array().unwrap().len(), 1);
    assert_eq!(file(&default, "src/lib.rs")["edition"], "2021");

    write(
        root,
        "Cargo.toml",
        format!("{workspace}default-members=['nested']\n"),
    );
    let chosen = results(root, &[], 7);
    assert_eq!(chosen["files"].as_array().unwrap().len(), 1);
    assert_eq!(file(&chosen, "nested/src/lib.rs")["edition"], "2024");
    let local = command(&["--json", "src/lib.rs"])
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(local.status.code(), Some(6), "{local:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&local.stdout).unwrap()["scope"],
        "file"
    );

    write(
        root,
        "Cargo.toml",
        format!("{workspace}default-members=['.', 'nested']\n"),
    );
    assert_eq!(results(root, &[], 7)["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        results(&root.join("nested/src"), &[], 7)["files"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn a_failure_has_a_file_and_edition_and_does_not_hide_other_results() {
    let dir = project("mod first; mod second; mod third;");
    let root = dir.path();
    write(root, "src/first.rs", BAD);
    write(root, "src/second.rs", GOOD);
    write(root, "src/third.rs", PROOF);
    let result = results(root, &["--cases", "7"], 7);
    let failed = target(file(&result, "src/first.rs"), "size");
    assert_eq!(failed["status"], "failed");
    assert_eq!(
        target(file(&result, "src/second.rs"), "size")["status"],
        "tested"
    );
    assert_eq!(
        target(file(&result, "src/third.rs"), "half")["status"],
        "proof_required"
    );
    let output = command(&["--cases", "7"])
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let text = String::from_utf8(output.stdout).unwrap();
    let replay = format!(
        "--edition 2021 --function size --replay {} -- src/first.rs",
        failed["failure"]["replay"].as_str().unwrap()
    );
    assert!(text.contains(&replay), "{text}");
    assert!(
        text.lines().last().unwrap().contains("scope=project"),
        "{text}"
    );
    let repeated = command(&replay.split_whitespace().collect::<Vec<_>>())
        .current_dir(root)
        .output()
        .unwrap();
    assert_eq!(repeated.status.code(), Some(7), "{repeated:?}");
}

#[test]
fn unresolvable_modules_and_cross_file_calls_stay_visible() {
    let dir = project(
        r#"
mod missing;
#[cfg(feature="optional")] mod conditional;
#[cfg_attr(any(), path="other.rs")] mod configured;
mod ambiguous;
mod inline { fn hidden() {} mod child; }
mod part;
fn cross(x: i8) -> i8 { part::id(x) }
fn external(x: i8) -> i8 { crate::part::id(x) }
"#,
    );
    let root = dir.path();
    for path in [
        "src/conditional.rs",
        "src/configured.rs",
        "src/ambiguous.rs",
        "src/ambiguous/mod.rs",
    ] {
        write(root, path, BAD);
    }
    write(root, "src/part.rs", "pub fn id(x: i8) -> i8 { x }");
    write(root, "src/inline/child.rs", "create_module!();");
    let result = results(root, &[], 8);
    assert_eq!(result["files"].as_array().unwrap().len(), 3);
    let lib = file(&result, "src/lib.rs");
    for (name, reason) in [
        ("mod missing", "missing.rs"),
        ("mod conditional", "cfg"),
        ("mod configured", "cfg"),
        ("mod ambiguous", "both"),
        ("mod inline", "inline"),
        ("cross", "module"),
        ("external", "crate"),
    ] {
        let item = target(lib, name);
        assert_eq!(item["status"], "unsupported");
        assert!(item["reason"].as_str().unwrap().contains(reason), "{item}");
    }
    assert_eq!(lib["targets"].as_array().unwrap().len(), 7);
    let child = file(&result, "src/inline/child.rs");
    assert_eq!(target(child, "create_module!")["status"], "unsupported");
    assert_eq!(
        target(file(&result, "src/part.rs"), "id")["status"],
        "tested"
    );
}

#[test]
fn a_project_needs_at_least_one_candidate() {
    for src in [
        "",
        "pub struct Only;",
        "mod missing;",
        "fn generic<T>(x: T) -> T { x }",
    ] {
        let dir = project(src);
        let result = results(dir.path(), &[], 2);
        assert_eq!(result["status"], "input_error");
        assert!(result["error"]["message"].is_string(), "{result}");
    }
}

#[test]
fn syntax_and_read_errors_name_the_file_and_preserve_failures() {
    let dir = project("mod broken; mod unreadable; mod part;");
    let root = dir.path();
    write(root, "src/broken.rs", "fn invalid(");
    write(root, "src/unreadable.rs", [0xff]);
    write(root, "src/part.rs", BAD);
    let result = results(root, &[], 2);
    for name in ["src/broken.rs", "src/unreadable.rs"] {
        let item = file(&result, name);
        assert_eq!(item["status"], "input_error");
        assert!(item["error"]["message"].is_string());
    }
    assert_eq!(file(&result, "src/broken.rs")["error"]["kind"], "syntax");
    let unreadable = &file(&result, "src/unreadable.rs")["error"]["message"];
    assert!(
        unreadable.as_str().unwrap().contains("read"),
        "{unreadable}"
    );
    assert_eq!(
        target(file(&result, "src/part.rs"), "size")["status"],
        "failed"
    );
}

#[test]
fn the_timeout_is_shared_and_lists_files_that_did_not_start() {
    let dir = project("mod later; pub fn wait() { loop {} }");
    write(dir.path(), "src/later.rs", "mod last;");
    write(dir.path(), "src/later/last.rs", GOOD);
    let result = results(dir.path(), &["--timeout", "3"], 124);
    for path in ["src/lib.rs", "src/later.rs", "src/later/last.rs"] {
        assert_eq!(file(&result, path)["status"], "timeout", "{result}");
    }
}

#[test]
fn file_only_options_and_bad_manifests_are_input_errors() {
    let dir = project(GOOD);
    for flag in ["--function", "--replay", "--keep", "--edition"] {
        let arg = if flag == "--edition" { "2024" } else { "size" };
        let result = results(dir.path(), &[flag, arg], 2);
        let message = result["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(flag) && message.contains("file"),
            "{result}"
        );
    }
    assert!(!dir.path().join("size").exists());
    package(dir.path(), "old", "edition='2015'");
    assert!(
        results(dir.path(), &[], 2)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("2015")
    );
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname='private-diagnostic'broken",
    );
    let invalid = results(dir.path(), &[], 2);
    assert!(!invalid.to_string().contains("private-diagnostic"));
    fs::remove_file(dir.path().join("Cargo.toml")).unwrap();
    results(dir.path(), &[], 2);
}

#[test]
fn an_argument_can_share_a_module_name_but_a_call_cannot_cross_files() {
    let dir = project(
        r#"
mod data;
mod inline { pub mod part; }
use self::data::id as imported;
pub fn size(data: &[u8]) -> usize { data.len() }
pub fn indirect(x: i8) -> i8 { imported(x) }
pub fn nested(x: i8) -> i8 { inline::part::id(x) }
"#,
    );
    for path in ["src/data.rs", "src/inline/part.rs"] {
        write(dir.path(), path, "pub fn id(x: i8) -> i8 { x }");
    }
    let result = results(dir.path(), &["--cases", "5"], 8);
    let root = file(&result, "src/lib.rs");
    assert_eq!(target(root, "size")["status"], "tested");
    for name in ["indirect", "nested"] {
        assert_eq!(target(root, name)["status"], "unsupported");
    }
}

#[test]
fn a_shared_file_is_checked_once_even_with_two_module_directories() {
    let dir = project("\u{feff}mod shared; #[path=\"shared.rs\"] mod alias;");
    let root = dir.path();
    write(root, "src/shared.rs", "mod child;");
    for path in ["src/child.rs", "src/shared/child.rs"] {
        write(root, path, PROOF);
    }
    let result = results(root, &[], 8);
    assert_eq!(result["files"].as_array().unwrap().len(), 4);
    assert_eq!(file(&result, "src/lib.rs")["status"], "empty");
    assert_eq!(file(&result, "src/shared.rs")["status"], "empty");
    write(root, "src/child.rs", "#[path=\"lib.rs\"] mod cycle;");
    let result = results(root, &[], 8);
    let cycle = target(file(&result, "src/child.rs"), "mod cycle");
    assert_eq!(cycle["status"], "unsupported");
    assert!(cycle["reason"].as_str().unwrap().contains("itself"));
}

#[test]
fn an_unsafe_module_needs_miri_in_a_project_too() {
    let dir = project("mod part;");
    write(
        dir.path(),
        "src/part.rs",
        "pub fn read(x: &i32) -> i32 { unsafe { *(x as *const i32) } }",
    );
    let available = unsafe_code::miri();
    let result = results(
        dir.path(),
        &["--cases", "5", "--miri-cases", "2"],
        if available { 6 } else { 8 },
    );
    let read = target(file(&result, "src/part.rs"), "read");
    let miri = unsafe_code::method(read, "miri");
    if available {
        assert_eq!(miri["inputs"], 2);
        assert_eq!(miri["status"], "passed");
    } else {
        assert_eq!(miri["status"], "missing");
        assert_eq!(read["status"], "incomplete");
    }
}

#[test]
fn a_tool_error_takes_priority_over_bad_input_and_a_failing_test() {
    let dir = project("mod bad; mod broken; mod compile;");
    let root = dir.path();
    write(root, "src/bad.rs", BAD);
    write(root, "src/broken.rs", "fn ");
    write(root, "src/compile.rs", "pub fn wrong(x: i8) -> i8 { true }");
    let result = results(root, &[], 3);
    assert_eq!(file(&result, "src/bad.rs")["exit_code"], 7);
    assert_eq!(file(&result, "src/broken.rs")["exit_code"], 2);
    assert_eq!(file(&result, "src/compile.rs")["exit_code"], 3);
}

#[test]
fn a_single_file_replay_runs_as_printed() {
    use std::env;

    let dir = tempfile::tempdir().unwrap();
    let name = "--sample's $value [1].rs";
    write(dir.path(), name, BAD);
    let output = command(&["--cases", "4", "--", name])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let replay = text
        .lines()
        .find_map(|line| line.strip_prefix("    replay: "))
        .unwrap();
    let quoted = if cfg!(windows) {
        "'--sample''s $value [1].rs'"
    } else {
        r"'--sample'\''s $value [1].rs'"
    };
    assert_eq!(
        replay,
        format!("cargo verificable test --function size --replay v1-00 -- {quoted}")
    );

    // Run the printed command with this build of cargo-verificable.
    let bin = Path::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .parent()
        .unwrap();
    let path = env::var_os("PATH").unwrap();
    let dirs = std::iter::once(bin.to_owned()).chain(env::split_paths(&path));
    let mut shell = if cfg!(windows) {
        let mut shell = Command::new("powershell.exe");
        shell
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!("{replay}\nexit $LASTEXITCODE"));
        shell
    } else {
        let mut shell = Command::new("sh");
        shell.args(["-c", replay]);
        shell
    };
    let again = shell
        .env("PATH", env::join_paths(dirs).unwrap())
        .env("CARGO_HOME", dir.path().join("home"))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(7), "{again:?}");
    let repeated = String::from_utf8(again.stdout).unwrap();
    for part in ["failure function_panicked", "data = []", replay] {
        assert!(
            text.contains(part) && repeated.contains(part),
            "{text}\n{repeated}"
        );
    }
}

#[test]
fn replay_quotes_the_path_and_includes_even_the_default_edition() {
    let dir = project("#[path=\"other file.rs\"] mod part;");
    package(dir.path(), "sample", "edition='2024'");
    write(dir.path(), "src/other file.rs", BAD);
    let output = command(&["--cases", "7"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text.lines().find(|l| l.contains("replay:")).unwrap();
    assert!(line.contains("--edition 2024 --function size"), "{line}");
    assert!(line.ends_with("-- 'src/other file.rs'"), "{line}");
}

#[cfg(unix)]
#[test]
fn project_metadata_runs_the_selected_cargo_without_build_or_download_variables() {
    use std::os::unix::fs::PermissionsExt;

    let dir = project(PROOF);
    let wrapper = dir.path().join("metadata-cargo");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
test "$1" = metadata
test "$CARGO_NET_OFFLINE" = true
test -z "${PRIVATE_VALUE+x}${CARGO_HTTP_PROXY+x}${CARGO_REGISTRY_TOKEN+x}${SSH_AUTH_SOCK+x}"
test -z "${RUSTC_WRAPPER+x}${CARGO_BUILD_RUSTFLAGS+x}${CARGO_PROFILE_DEV_OVERFLOW_CHECKS+x}"
echo metadata > "$0.log"
exec cargo "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let output = command(&["--json", "--fresh"])
        .env("CARGO", &wrapper)
        .env("PRIVATE_VALUE", "private-value")
        .env("CARGO_REGISTRY_TOKEN", "private-value")
        .env("CARGO_HTTP_PROXY", "https://proxy.invalid")
        .env("SSH_AUTH_SOCK", "private-value")
        .env("CARGO_BUILD_RUSTFLAGS", "unlisted")
        .env("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "false")
        .env("RUSTC_WRAPPER", "/nonexistent")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(8), "{output:?}");
    assert_eq!(
        fs::read_to_string(wrapper.with_extension("log")).unwrap(),
        "metadata\n"
    );
    assert!(!dir.path().join("Cargo.lock").exists());
    assert!(!dir.path().join("target").exists());
}

#[test]
fn discovery_rejects_ambient_output_paths_before_running_cargo() {
    let dir = project(GOOD);
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("missing-cargo");
    for (file, setting) in [("config", "target-dir"), ("config.toml", "build-dir")] {
        let key = format!("build.{setting}");
        write(home.path(), file, format!("{key}='private-output'\n"));
        for json in [false, true] {
            let mut cmd = command(&["--fresh"]);
            if json {
                cmd.arg("--json");
            }
            let output = cmd
                .current_dir(dir.path())
                .env("CARGO_HOME", home.path())
                .env("CARGO", &missing)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(3), "{output:?}");
            let reason = String::from_utf8(output.stderr).unwrap();
            if json {
                let report: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(report["exit_code"], 3);
                assert_eq!(report["verified"], false);
            } else {
                assert!(
                    reason.contains(&format!("$CARGO_HOME/{file} sets `{key}`")),
                    "{reason}"
                );
            }
            for text in [
                reason.as_str(),
                std::str::from_utf8(&output.stdout).unwrap(),
            ] {
                assert!(!text.contains("private-output"));
                assert!(!text.contains(&*home.path().to_string_lossy()));
            }
        }
        fs::remove_file(home.path().join(file)).unwrap();
    }
    // The project can still specify its own target directory.
    write(
        dir.path(),
        ".cargo/config.toml",
        "[build]\ntarget-dir='artifacts'\n",
    );
    let result = command(&["--fresh", "--json"])
        .current_dir(dir.path())
        .env("CARGO_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(6), "{result:?}");
    assert!(!dir.path().join("Cargo.lock").exists());
    assert!(!dir.path().join("artifacts").exists());
}

#[cfg(unix)]
#[test]
fn cargo_metadata_has_the_same_timeout_as_the_tests() {
    use std::os::unix::fs::PermissionsExt;
    let dir = project(GOOD);
    let script = dir.path().join("slow-cargo");
    fs::write(&script, "#!/bin/sh\nexec /bin/sleep 10\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let output = command(&["--timeout", "1", "--json"])
        .env("CARGO", &script)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["error"]["stage"], "metadata");
    assert_eq!(result["exit_code"], 124);
    assert_eq!(result["scope"], "project");
}
