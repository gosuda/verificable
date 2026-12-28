use std::{fs, process::Command, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan, verification_mode};

const PICK: &str = "#[hax_lib::ensures(|r| r == x)] fn pick(x: u8) -> u8 { x }";
const HIDDEN: &str = "#[cfg(test)] mod tests {
    #[hax_lib::ensures(|r| false)] fn hidden(x: u8) -> u8 { x }
}";

#[test]
fn strict_apis_cannot_skip_a_blocked_explicit_contract() {
    let root = tempfile::tempdir().unwrap();
    let keep = root.path().join("unused");
    let verifier = Verifier {
        keep: Some(keep.clone()),
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    for src in [
        format!("{PICK}\n{HIDDEN}"),
        format!("{HIDDEN}\nfn plain(x: u8) -> u8 {{ x }}"),
        format!(
            "{PICK}\n#[cfg(test)] mod tests {{
            use hax_lib::ensures as post;
            #[post(|r| false)] fn hidden(x:u8) -> u8 {{ x }}
        }}"
        ),
        format!(
            "{PICK}\n#[cfg(test)] mod tests {{
            #[cfg_attr(test, hax_lib::requires(false))] fn hidden(x:u8) -> u8 {{ x }}
        }}"
        ),
        PICK.replace("r == x", "r == missing"),
    ] {
        let inventory = scan(&src, None).unwrap();
        assert!(
            inventory
                .blockers
                .iter()
                .any(|s| s.contains("unsupported explicit contract"))
        );
        assert!(
            matches!(verification_mode(&src), Err(Error::Input(_))),
            "{src}"
        );
        assert!(matches!(verifier.verify(&src), Err(Error::Input(_))));
        assert!(matches!(
            verifier.verify_contracts(&src),
            Err(Error::Input(_))
        ));
        assert!(!keep.exists());
    }
}

#[test]
fn strict_cli_fails_before_creating_a_workspace_even_with_file_scope() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("source.rs");
    let keep = root.path().join("unused");
    let src = format!("{PICK}\n{HIDDEN}");
    fs::write(&file, &src).unwrap();
    let inventory = scan(&src, None).unwrap();
    assert_eq!(inventory.scope, Scope::File);
    assert_eq!(inventory.targets.len(), 1);
    assert!(!inventory.blockers.is_empty());
    for json in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        command.env("PATH", "").args(["verificable", "--strict"]);
        if json {
            command.arg("--json");
        }
        let out = command
            .arg("--keep")
            .arg(&keep)
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(!keep.exists());
        if json {
            let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(reply["blockers"], inventory.json()["blockers"]);
            assert_eq!(reply["status"], "input_error");
            assert_eq!(reply["verified"], false);
            assert_eq!(reply["file_verified"], false);
            assert_eq!(reply["replayed"], 0);
            assert_eq!(reply["theorems"], serde_json::json!([]));
        } else {
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains("unsupported explicit contract"));
        }
    }
}

#[test]
fn ordinary_test_modules_do_not_expand_or_reduce_strict_coverage() {
    let src = format!(
        "{PICK}\n#[cfg(test)] mod tests {{
        #[test] fn checks_pick() {{ assert_eq!(super::pick(1), 1); }}
    }}"
    );
    assert_eq!(verification_mode(&src).unwrap(), Mode::Contracts);
    let verifier = Verifier {
        timeout: Duration::ZERO,
        ..Verifier::default()
    };
    assert!(matches!(
        verifier.verify_contracts(&src),
        Err(Error::Timeout("hax"))
    ));
    for scoped in [
        include_str!("../cases/calls.rs"),
        include_str!("../cases/account.rs"),
    ] {
        assert!(plan(scoped, None).is_ok());
        assert!(matches!(verification_mode(scoped), Err(Error::Input(_))));
    }
}

#[test]
fn automatic_postconditions_use_a_fresh_name_per_function() {
    let items = [
        (
            "fn read(verificable_result: &u16) -> u16 { *verificable_result }",
            "verificable_result_",
        ),
        (
            "pub fn set(x: &mut u8, verificable_result_: u8, verificable_result: u8) -> u8 { *x = verificable_result; *x }",
            "verificable_result__",
        ),
        (
            "fn scalar(verificable_result: bool) -> bool { verificable_result }",
            "verificable_result_",
        ),
        (
            "fn local(x: u8) -> u8 { let verificable_result = x; verificable_result }",
            "verificable_result",
        ),
    ];
    let mut plain = String::new();
    let mut annotated = String::new();
    for (item, name) in items {
        plain.push_str(&format!("{item}\n"));
        annotated.push_str(&format!("#[hax_lib::ensures(|{name}| true)]\n{item}\n"));
    }
    for strict in [false, true] {
        let temp = verificable::Workspace::create(None).unwrap();
        let keep = temp.dir().join("proof");
        let verifier = Verifier {
            timeout: Duration::ZERO,
            keep: Some(keep.clone()),
            ..Verifier::default()
        };
        let result = if strict {
            verifier.verify(&plain)
        } else {
            verifier.verify_selected(&plain, None).map(|s| s.report)
        };
        assert!(matches!(result, Err(Error::Timeout("hax"))));
        let copy = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
        assert_eq!(copy, annotated);
        assert_eq!(verification_mode(&copy).unwrap(), Mode::Contracts);
        assert_eq!(plan(&copy, None).unwrap().len(), items.len());
    }
}
