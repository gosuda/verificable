//! Public compare protocol, without a proof toolchain.
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const QUOTA: &str = include_str!("../demo/quota/quota.rs");
const IDENT: &str = "#[hax_lib::ensures(|r| r == x)]\npub fn ident(x: u8) -> u8 { x }";
const OTHER: &str = "#[hax_lib::ensures(|r| r == y)]\nfn other(y: u8) -> u8 { y }";

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args(["verificable", "compare"])
        .args(args)
        .env("PATH", root)
        .env("CARGO_HOME", root)
        .env_remove("CARGO")
        .current_dir(root)
        .output()
        .unwrap()
}

fn result(out: Output, code: i32) -> Value {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["exit_code"], code);
    assert!(value["review_required"].is_boolean());
    assert!(value["changes"].is_array());
    assert_eq!(value["implication"], "unknown");
    assert_eq!(value["recheck"]["replayed"], 0);
    assert_eq!(value["recheck"]["theorems"], json!([]));
    value
}

fn compare(before: &str, after: &str, flags: &[&str], code: i32) -> Value {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("old file.rs"), before).unwrap();
    fs::write(root.join("new.rs"), after).unwrap();
    let mut args = vec!["--baseline", "old file.rs", "--json"];
    args.extend_from_slice(flags);
    args.push("new.rs");
    let out = run(root, &args);
    assert_eq!(
        fs::read(root.join("old file.rs")).unwrap(),
        before.as_bytes()
    );
    assert_eq!(fs::read(root.join("new.rs")).unwrap(), after.as_bytes());
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    result(out, code)
}

fn change<'a>(report: &'a Value, kind: &str) -> &'a Value {
    report["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == kind)
        .unwrap_or_else(|| panic!("missing {kind} in {report}"))
}

#[test]
fn quota_policy_changes_are_visible_even_if_the_body_agrees_with_the_new_policy() {
    let edited = QUOTA.replace("amount > 0", "amount > 1");
    assert_eq!(edited.matches("amount > 1").count(), 2);
    for flags in [&[][..], &["--function", "Quota::try_reserve"]] {
        let v = compare(QUOTA, &edited, flags, 5);
        assert_eq!(v["status"], "review_required");
        assert_eq!(v["review_required"], true);
        assert_eq!(v["recheck"]["status"], "not_requested");
        assert_eq!(v["changes"].as_array().unwrap().len(), 1);
        let post = change(&v, "ensures");
        assert_eq!(post["target"], "Quota::try_reserve");
        assert!(post["before"].as_str().unwrap().contains("amount > 0"));
        assert!(post["after"].as_str().unwrap().contains("amount > 1"));
        assert!(!v.to_string().contains("self.remaining -="));
    }
    let v = compare(QUOTA, &edited, &["--function", "Quota::cancel"], 0);
    assert_eq!(v["changes"], json!([]));
}

#[test]
fn reports_new_assumptions_lost_state_guarantees_and_contract_removal() {
    let tighter = format!("#[hax_lib::requires(x != 0)]\n{IDENT}");
    let v = compare(IDENT, &tighter, &[], 5);
    let pre = change(&v, "requires");
    assert!(pre["before"].is_null());
    assert_eq!(pre["after"], "x != 0");
    let account = include_str!("../cases/account.rs");
    let removed = account.replacen(" && future(self).id == self.id", "", 1);
    let v = compare(account, &removed, &[], 5);
    let post = change(&v, "ensures");
    assert_eq!(post["target"], "Account::set");
    assert!(post["before"].as_str().unwrap().contains("future(self).id"));
    assert!(!post["after"].as_str().unwrap().contains("future(self).id"));
    let v = compare(IDENT, IDENT.lines().last().unwrap(), &[], 5);
    assert_eq!(change(&v, "mode")["after"], "panic-freedom");
    assert!(change(&v, "ensures")["after"].is_null());
}

#[test]
fn identical_headers_and_body_only_edits_need_no_tools() {
    let source = format!("\u{feff}// UTF-8\r\n/// 🦀 {{\r\n{IDENT}");
    let edited = source.replace("{ x }", "{ /* } */ if x == 0 { 0 } else { x } }");
    for after in [&source, &edited] {
        let v = compare(&source, after, &[], 0);
        assert_eq!(v["status"], "unchanged");
        assert_eq!(v["review_required"], false);
        assert_eq!(v["changes"], json!([]));
        assert_eq!(v["recheck"]["status"], "not_requested");
        assert!(v["recheck"]["edition"].is_null());
    }
    let v = compare(&source, &edited.replace("🦀", "게"), &[], 5);
    assert_eq!(change(&v, "header")["target"], "ident");
}

#[test]
fn review_is_required_when_targets_coverage_or_matching_types_change() {
    let pair = format!("{IDENT}\n{OTHER}");
    let renamed = IDENT.replace("ident", "same");
    let v = compare(IDENT, &renamed, &["--recheck", "--edition", "2021"], 5);
    assert_eq!(change(&v, "target_removed")["target"], "ident");
    assert_eq!(change(&v, "target_added")["target"], "same");
    assert_eq!(v["recheck"]["status"], "unavailable");
    assert_eq!(v["recheck"]["edition"], "2021");
    for (old, new, kind) in [
        (pair, IDENT.to_owned(), "target_removed"),
        (IDENT.to_owned(), IDENT.replace("u8", "u16"), "signature"),
        (
            QUOTA.to_owned(),
            QUOTA.replace("pub generation", "generation"),
            "type_definition",
        ),
        (IDENT.to_owned(), format!("mod hidden;\n{IDENT}"), "scope"),
        (
            format!("mod first;\n{IDENT}"),
            format!("mod second;\n{IDENT}"),
            "exclusions",
        ),
    ] {
        let v = compare(&old, &new, &["--recheck"], 5);
        assert_eq!(v["review_required"], true);
        assert_eq!(v["recheck"]["status"], "unavailable");
        change(&v, kind);
    }
}

#[test]
fn tracks_the_exact_transitive_enum_definition_including_raw_names() {
    let old = "\u{feff}// δ\r\nenum r#Flag { Off, On }\r\nenum Event { Set(Flag) }\r\n\
               struct Entry { id: u32, event: Event }\r\n\
               impl Entry { const fn id(&self) -> u32 { self.id } }";
    let same = compare(old, old, &[], 0);
    assert_eq!(same["changes"], json!([]));
    let new = old.replace("Off, On", "Off, On, Pending");
    let v = compare(old, &new, &["--function", "Entry::id", "--recheck"], 5);
    let definition = change(&v, "type_definition");
    assert_eq!(definition["target"], "Flag");
    assert_eq!(definition["before"], "enum r#Flag { Off, On }");
    assert_eq!(definition["after"], "enum r#Flag { Off, On, Pending }");
    assert_eq!(v["recheck"]["status"], "unavailable");
}

#[test]
fn invalid_or_blocked_inputs_stop_before_verification() {
    let blocked = format!("#[hax_lib::requires(false)]\n{IDENT}");
    for (old, new) in [
        ("no Rust here", IDENT),
        (&blocked, IDENT),
        (IDENT, &blocked),
        (IDENT, ""),
    ] {
        let v = compare(old, new, &["--recheck"], 2);
        assert_eq!(v["status"], "input_error");
        assert_eq!(v["recheck"]["status"], "unavailable");
    }
    let v = compare(IDENT, OTHER, &["--function", "ident"], 2);
    assert_eq!(change(&v, "target_removed")["target"], "ident");
}

#[test]
fn compatible_rechecks_propagate_missing_tool_failures() {
    let edited = QUOTA.replace("amount > 0", "amount > 1");
    let v = compare(QUOTA, &edited, &["--recheck"], 3);
    assert_eq!(v["status"], "tool_error");
    assert_eq!(v["review_required"], true);
    assert_eq!(v["recheck"]["status"], "tool_error");
    assert_eq!(v["recheck"]["edition"], "2024");
    assert_eq!(change(&v, "ensures")["target"], "Quota::try_reserve");
}

#[test]
fn edition_requires_a_recheck_and_one_supported_year() {
    for (flags, reason) in [
        (&["--edition", "2021"][..], "requires --recheck"),
        (&["--edition", "2024"], "requires --recheck"),
        (&["--recheck", "--edition", "2018"], "testing only"),
        (&["--edition", "PRIVATE", "--recheck"], "2021 or 2024"),
        (
            &["--edition", "2021", "--recheck", "--edition", "2024"],
            "only once",
        ),
        (
            &["--recheck", "--edition", "2024", "--edition", "2024"],
            "only once",
        ),
        (&["--recheck", "--edition"], "2021 or 2024"),
    ] {
        let v = compare(IDENT, IDENT, flags, 2);
        assert_eq!(v["status"], "input_error");
        assert!(v["recheck"]["edition"].is_null());
        assert_eq!(
            v["recheck"]["status"],
            if flags.contains(&"--recheck") {
                "unavailable"
            } else {
                "not_requested"
            }
        );
        let message = v["message"].as_str().unwrap();
        assert!(
            message.contains("--edition") && message.contains(reason),
            "{message}"
        );
        assert!(!message.contains("PRIVATE"));
    }
}

#[cfg(unix)]
#[test]
fn only_recheck_launches_tools_and_hands_over_the_old_contract_on_the_new_body() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let body = IDENT.replace("{ x }", "{ 7 }");
    fs::write(root.join("base.rs"), IDENT).unwrap();
    fs::write(root.join("now.rs"), body.replace("r == x", "true")).unwrap();
    for tool in ["git", "lean", "lake", "cargo-hax"] {
        let path = root.join(tool);
        fs::write(
            &path,
            "#!/bin/sh\n/bin/cat src/lib.rs > \"$0.called\"\n/bin/cat Cargo.toml > \"$0.manifest\"\necho PRIVATE >&2\nexit 17\n",
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let args = &["--json", "--baseline", "base.rs", "now.rs"][..];
    result(run(root, args), 5);
    assert_eq!(fs::read_dir(root).unwrap().count(), 6);
    for (flags, year) in [
        (&["--recheck"][..], "2024"),
        (
            &["--edition", "2021", "--recheck", "--function", "ident"],
            "2021",
        ),
        (&["--recheck", "--edition", "2024"], "2024"),
    ] {
        let out = run(root, &[args, flags].concat());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE"));
        let v = result(out, 3);
        assert!(!v.to_string().contains("PRIVATE"));
        assert!(v["message"].as_str().unwrap().contains("hax"));
        assert_eq!(v["recheck"]["status"], "tool_error");
        assert_eq!(v["recheck"]["edition"], year);
        assert!(v.get("edition").is_none());
        assert_eq!(v["review_required"], true);
        let manifest = fs::read_to_string(root.join("cargo-hax.manifest")).unwrap();
        let manifest: toml::Table = toml::from_str(&manifest).unwrap();
        assert_eq!(manifest["package"]["edition"].as_str(), Some(year));
        assert_eq!(
            fs::read_to_string(root.join("cargo-hax.called"))
                .unwrap()
                .trim(),
            body
        );
    }
}

#[test]
fn rejects_ambiguous_arguments_and_treats_paths_after_the_separator_literally() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for path in ["a.rs", "--json", "--edition", "--recheck"] {
        fs::write(root.join(path), IDENT).unwrap();
    }
    for args in [
        &["--json", "a.rs"][..],
        &["--baseline", "a.rs", "--json"],
        &["--baseline", "a.rs", "--baseline", "a.rs", "--json", "a.rs"],
        &["--baseline", "a.rs", "--json", "--json", "a.rs"],
        &["--baseline", "a.rs", "--function", "--json", "a.rs"],
        &[
            "--baseline",
            "a.rs",
            "--recheck",
            "--edition",
            "--json",
            "a.rs",
        ],
        &["--apply", "--json", "--baseline", "a.rs", "a.rs"],
        &["--baseline", "a.rs", "--json", "a.rs", "a.rs"],
        &["--baseline", "PRIVATE", "--json", "a.rs"],
    ] {
        let v = result(run(root, args), 2);
        assert_eq!(v["status"], "input_error");
        assert!(!v.to_string().contains("PRIVATE"));
    }
    let out = run(root, &["--baseline", "a.rs", "--", "--json"]);
    assert!(out.status.success(), "{out:?}");
    assert!(serde_json::from_slice::<Value>(&out.stdout).is_err());
    for path in ["--edition", "--recheck"] {
        let v = result(run(root, &["--baseline", "a.rs", "--json", "--", path]), 0);
        assert_eq!(v["recheck"]["status"], "not_requested");
        assert!(v["recheck"]["edition"].is_null());
    }
}
