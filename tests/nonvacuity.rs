//! A precondition must be safe to evaluate and have a checked input before
//! registration or verification. Scanning still explains rejected contracts.
use std::{fs, path::Path, process::Command, time::Duration};

use verificable::{Error, Mode, Precondition, Scope, Verifier, plan, scan, verification_mode};

fn free(condition: &str) -> String {
    format!(
        "#[hax_lib::requires({condition})]
         #[hax_lib::ensures(|r| r != x)]
         pub fn pick(x: u8) -> u8 {{ x }}"
    )
}

fn method(condition: &str, mutable: bool) -> String {
    let implementation = if mutable {
        "#[hax_lib::ensures(|r| r == self.balance && future(self).balance == x)]
         fn pick(&mut self, x: u8) -> u8 {
             let old = self.balance;
             self.balance = x;
             old
         }"
    } else {
        "#[hax_lib::ensures(|r| r == self.balance)]
         fn pick(&self, x: u8) -> u8 { self.balance }"
    };
    format!(
        "struct Account {{ balance: u8, enabled: bool }}
         #[hax_lib::attributes]
         impl Account {{
             #[hax_lib::requires({condition})]
             {implementation}
         }}"
    )
}

fn rejected<T>(result: Result<T, Error>, diagnostic: &str) {
    match result {
        Err(Error::Input(reason)) => assert!(reason.contains(diagnostic), "{reason}"),
        _ => panic!("expected an input error containing {diagnostic}"),
    }
}

fn blocked(source: &str, name: &str, status: &str) {
    let root = tempfile::tempdir().unwrap();
    let keep = root.path().join("keep");
    let verifier = Verifier {
        timeout: Duration::ZERO,
        keep: Some(keep.clone()),
        ..Verifier::default()
    };
    let diagnostic = format!("{name}: precondition={status}");
    if name == "pick" {
        rejected(verification_mode(source), &diagnostic);
        rejected(verifier.verify(source), &diagnostic);
        rejected(verifier.verify_contracts(source), &diagnostic);
    }
    for filter in [None, Some(name)] {
        let inventory = scan(source, filter).unwrap();
        let json = inventory.json();
        let pre = &json["targets"][0]["precondition"];
        assert_eq!(json["verified"], false);
        assert_eq!(pre["status"], status, "{source}");
        assert!(pre.get("inputs").is_none());
        let reason = pre["reason"].as_str().unwrap();
        assert!(!reason.is_empty());
        assert!(
            inventory
                .blockers
                .iter()
                .any(|blocker| blocker.contains(&diagnostic) && blocker.contains(reason)),
            "{inventory:?}"
        );
        let pins = [(name, Mode::Contracts)];
        rejected(plan(source, filter), &diagnostic);
        rejected(verifier.verify_selected(source, filter), &diagnostic);
        rejected(verifier.verify_pinned(source, filter, &pins), &diagnostic);
        rejected(
            verifier.verify_pinned_scope(source, filter, &pins, inventory.scope, &[name]),
            &diagnostic,
        );
    }
    assert!(!keep.exists());
}

#[test]
fn impossible_and_unresolved_requirements_stop_every_verifier() {
    for condition in ["false", "x != x", "x > 17 && x <= 17"] {
        blocked(&free(condition), "pick", "impossible");
    }
    for condition in [
        "x * 2 == 7",
        "x < 255 && x * 2 == 7",
        "x + 1 > 0",
        "1 / x == 1",
    ] {
        blocked(&free(condition), "pick", "panics");
    }
    for condition in ["x < 256", "x == 0u16", "{ let x = 1; x == 0 }"] {
        blocked(&free(condition), "pick", "unknown");
    }
    // No overflow here. The comparison search cannot decide this arithmetic
    // condition, so it must not authorize an unchecked conditional proof.
    let wide = free("x <= 127 && x * 2 == 7").replace("u8", "u32");
    blocked(&wide, "pick", "unknown");
}

// x * 2 == 7 has no solution and x + 1 > 0 holds almost everywhere. Both also
// overflow. A user needs to know which of these facts to fix, and where.
#[test]
fn a_condition_that_can_panic_is_reported_apart_from_one_without_solutions() {
    let status = |condition: &str| {
        let inventory = scan(&free(condition), None).unwrap();
        let text = inventory.targets[0].precondition.to_string();
        (inventory.json()["targets"][0]["precondition"].clone(), text)
    };
    let reason = "evaluating it overflows or divides by zero";
    for (condition, input, satisfiable, tail) in [
        ("x * 2 == 7", "128", false, "no input satisfies it"),
        ("x + 1 > 0", "255", true, "another input satisfies it"),
        ("1 / x == 1", "0", true, "another input satisfies it"),
    ] {
        let (json, text) = status(condition);
        assert_eq!(
            json,
            serde_json::json!({
                "status": "panics",
                "panics_on": [{"name": "x", "value": input}],
                "satisfiable": satisfiable,
                "reason": reason,
            }),
            "{condition}"
        );
        assert_eq!(
            text,
            format!("precondition=panics ({reason} at x={input}, {tail})")
        );
    }
    let (json, _) = status("x <= 127 && x * 2 == 7");
    assert_eq!(json["status"], "impossible");
    let (json, _) = status("x < 255 && x + 1 > 0");
    assert_eq!(json["status"], "witness");
    // The wide search cannot tell whether any other input satisfies this.
    let wide = free("x * 2 == 7").replace("u8", "u32");
    let inventory = scan(&wide, None).unwrap();
    let json = &inventory.json()["targets"][0]["precondition"];
    assert_eq!(json["status"], "panics");
    assert_eq!(json["satisfiable"], serde_json::Value::Null);
    let text = inventory.targets[0].precondition.to_string();
    assert!(
        text.ends_with(", satisfiability not established)"),
        "{text}"
    );
}

#[test]
fn selecting_a_valid_sibling_retains_every_blocking_reason() {
    let source = [
        free("true"),
        free("x + 1 > 0").replace("pick", "partial"),
        free("false").replace("pick", "dead"),
    ]
    .join("\n");
    rejected(verification_mode(&source), "partial: precondition=panics");
    for filter in [None, Some("pick")] {
        let inventory = scan(&source, filter).unwrap();
        for diagnostic in [
            "partial: precondition=panics",
            "dead: precondition=impossible",
        ] {
            assert!(inventory.blockers.iter().any(|b| b.contains(diagnostic)));
            rejected(plan(&source, filter), diagnostic);
        }
    }
}

#[test]
fn receiver_inputs_are_checked_before_the_method_runs() {
    for mutable in [false, true] {
        let name = "Account::pick";
        for condition in [
            "self.enabled && !self.enabled",
            "self.balance > x && x == 255",
        ] {
            blocked(&method(condition, mutable), name, "impossible");
        }
        for condition in [
            "self.balance + 1 > 0",
            "self.enabled || x / self.balance == 0",
        ] {
            blocked(&method(condition, mutable), name, "panics");
        }
        let valid = method(
            "self.enabled && self.balance < 255 && self.balance + 1 == x && x == 255",
            mutable,
        );
        let inventory = scan(&valid, Some(name)).unwrap();
        assert_eq!(
            inventory.targets[0].precondition,
            Precondition::Witness(vec![
                ("verificable_field0".into(), "254".into()),
                ("verificable_field1".into(), "true".into()),
                ("x".into(), "255".into()),
            ])
        );
        assert_eq!(
            plan(&valid, Some(name)).unwrap(),
            [(name.into(), Mode::Contracts)]
        );
    }
}

#[test]
fn whole_receivers_check_the_same_guards_over_scalar_fields() {
    let source = "enum Kind { A, B(u16) }
        struct Entry { floor: u8, kind: Kind, enabled: bool }
        #[hax_lib::attributes]
        impl Entry {
            #[hax_lib::requires(self.enabled || self.floor + 1 > 0)]
            #[hax_lib::ensures(|r| r == self.floor)]
            fn get(&self) -> u8 { self.floor }
        }";
    blocked(source, "Entry::get", "panics");
    let safe = source.replace("|| self.floor +", "|| self.floor < 255 && self.floor +");
    let inventory = scan(&safe, None).unwrap();
    assert!(inventory.blockers.is_empty(), "{inventory:?}");
    assert_eq!(
        inventory.targets[0].precondition,
        Precondition::Witness(vec![
            ("verificable_self.floor".into(), "0".into()),
            ("verificable_self.enabled".into(), "false".into()),
        ])
    );
}

#[test]
fn a_checked_witness_allows_planning_without_claiming_the_body_is_correct() {
    for condition in [
        "x < 255 && x + 1 > 0",
        "x == 0 || 10 / x <= 10",
        "if x > 0 { x - 1 < x } else { true }",
    ] {
        let source = free(condition);
        let inventory = scan(&source, None).unwrap();
        assert_eq!(inventory.scope, Scope::File);
        assert!(!inventory.json()["verified"].as_bool().unwrap());
        assert_eq!(
            inventory.targets[0].precondition,
            Precondition::Witness(vec![("x".into(), "0".into())])
        );
        assert_eq!(verification_mode(&source).unwrap(), Mode::Contracts);
        assert_eq!(
            plan(&source, None).unwrap(),
            [("pick".into(), Mode::Contracts)]
        );
    }
    for source in [
        include_str!("../cases/packet.rs"),
        include_str!("../cases/names.rs"),
        include_str!("../cases/account.rs"),
        include_str!("../cases/plain.rs"),
    ] {
        assert!(!plan(source, None).unwrap().is_empty());
    }
}

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(root)
        .env("CARGO", root.join("missing-cargo"))
        .env("PATH", "");
    cmd
}

#[test]
fn command_line_reports_the_scan_reason_before_starting_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (condition, status) in [("x * 2 == 7", "panics"), ("false", "impossible")] {
        let source = free(condition);
        fs::write(root.join("subject.rs"), &source).unwrap();
        let out = cli(root)
            .args(["scan", "--json", "subject.rs"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let mut expected = scan(&source, None).unwrap().json();
        if status == "panics" {
            assert_eq!(&source[20..25], "x * 2");
            expected["targets"][0]["precondition"]["panic"] = serde_json::json!({
                "operation":"mul", "kind":"overflow", "range":{"start":20, "end":25}
            });
        }
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
            expected
        );
        for args in [&[][..], &["--strict"], &["--function", "pick"]] {
            let out = cli(root)
                .args(args)
                .args(["--keep", "keep", "subject.rs"])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2));
            assert!(out.stdout.is_empty());
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert!(
                stderr.contains(&format!("pick: precondition={status}")),
                "{stderr}"
            );
            assert!(!root.join("keep").exists());
        }
    }
}

#[test]
fn init_rejects_bad_assumptions_before_cargo_metadata_or_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n[dev-dependencies]\nverificable='0.1.2'\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    for (source, name, status) in [
        (free("x * 2 == 7"), "pick", "panics"),
        (free("false"), "pick", "impossible"),
        (
            method("self.balance + 1 > 0", true),
            "Account::pick",
            "panics",
        ),
    ] {
        fs::write(root.join("src/lib.rs"), &source).unwrap();
        for args in [&[][..], &["--function", name]] {
            let out = cli(root).arg("init").args(args).output().unwrap();
            assert_eq!(out.status.code(), Some(2));
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert!(
                stderr.contains(&format!("{name}: precondition={status}")),
                "{stderr}"
            );
            assert_eq!(
                fs::read_to_string(root.join("Cargo.toml")).unwrap(),
                manifest
            );
            assert!(!root.join("tests").exists());
        }
    }
}
