use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan};

#[path = "borrow/amount.rs"]
mod amount;

const ORIGINAL: &str = "pub struct Slot { pub value: u8 }
pub struct Batch { pub slot: Slot }

impl Batch {
    pub fn amount(&self) -> u8 { self.slot.value }
}

pub fn copy_amount(dst: &mut u8, src: &u8) -> u8 {
    *dst = *src;
    *dst
}
";
const CONTRACTS: &str = include_str!("borrow/amount.rs");

const SHIFT: &str = "
#[hax_lib::ensures(|r| r == *left && *future(left) == *src && *future(right) == *left)]
pub fn shift(left: &mut u8, src: &u8, right: &mut u8) -> u8 {
    let old = *left;
    *left = *src;
    *right = old;
    old
}";

fn annotated() -> String {
    ORIGINAL
        .replace("impl Batch", "#[hax_lib::attributes]\nimpl Batch")
        .replace(
            "pub fn amount",
            "#[hax_lib::ensures(|r| r == self.slot.value)]\n    pub fn amount",
        )
        .replace(
            "pub fn copy_amount",
            "#[hax_lib::ensures(|r| r == *src && *future(dst) == *src)]\npub fn copy_amount",
        )
}

// The first two inputs encode (1, 0). The last encodes the two slots
// (0, 1) and a new value of 0. Keep every contract intact.
fn faults() -> [(&'static str, String, &'static str); 3] {
    [
        (
            "Batch::amount",
            "        self.slot.value\n",
            "        self.other.value\n",
            "v1-0100",
        ),
        ("copy_amount", "*dst = *src;\n    *dst", "*src", "v1-0100"),
        (
            "Batch::replace",
            "self.slot.value = next;",
            "self.slot.value = next; self.other.value = next;",
            "v1-000100",
        ),
    ]
    .map(|(name, good, bad, replay)| {
        assert_eq!(CONTRACTS.matches(good).count(), 1);
        (name, CONTRACTS.replace(good, bad), replay)
    })
}

#[test]
fn recorded_counterexamples_still_fail_each_contract() {
    use verificable::testing::{Kind, Status, Tester};
    for (name, source, token) in faults() {
        let plan = Tester::default().plan(&source, Some(name)).unwrap();
        assert_eq!(plan.targets[0].status, Status::ProofRequired, "{name}");
        let report = Tester {
            replay: Some(token.into()),
            ..Tester::default()
        }
        .test(&source, Some(name))
        .unwrap();
        assert_eq!(report.exit_code(), 7);
        assert_eq!(report.targets.len(), 1);
        assert_eq!(report.targets[0].status, Status::Failed, "{report:?}");
        let failure = report.targets[0].failure.as_ref().unwrap();
        assert_eq!(failure.kind, Kind::EnsuresViolated);
        assert_eq!(failure.replay, token);
        assert_eq!(failure.result.as_deref(), Some("0"));
    }
}

#[test]
fn replay_of_a_fixed_method_does_not_claim_a_proof() {
    use verificable::testing::{Status, Tester};
    let mut tester = Tester {
        replay: Some("v1-0100".into()),
        ..Tester::default()
    };
    let name = Some("Batch::amount");
    let report = tester.test(CONTRACTS, name).unwrap();
    assert_eq!(report.exit_code(), 8, "{report:?}");
    assert_eq!(report.targets[0].status, Status::Incomplete);
    assert!(!report.file_verified);
    tester.prove = true;
    assert!(matches!(tester.test(CONTRACTS, name), Err(Error::Input(_))));
}

#[test]
fn every_byte_pair_distinguishes_the_slots_and_checks_both_borrows() {
    use amount::{Batch, Slot, copy_amount};
    for value in 0..=u8::MAX {
        for other in 0..=u8::MAX {
            let mut batch = Batch {
                slot: Slot { value },
                other: Slot { value: other },
            };
            assert_eq!(batch.amount(), value);
            assert_eq!((batch.slot.value, batch.other.value), (value, other));
            let mut dst = value;
            let src = other;
            assert_eq!(copy_amount(&mut dst, &src), other);
            assert_eq!((dst, src), (other, other));
            let next = value.wrapping_add(1);
            assert_eq!(batch.replace(next), value);
            assert_eq!((batch.slot.value, batch.other.value), (next, other));
        }
    }
}

#[test]
fn scan_and_extract_the_original_bodies() {
    for (source, mode) in [
        (ORIGINAL, Mode::PanicFreedom),
        (annotated().as_str(), Mode::Contracts),
        (CONTRACTS, Mode::Contracts),
    ] {
        let inventory = scan(source, None).unwrap();
        assert!(inventory.blockers.is_empty(), "{inventory:?}");
        assert_eq!(inventory.scope, Scope::File);
        assert!(inventory.excluded.is_empty());
        let mut expected = vec![("Batch::amount".to_owned(), mode)];
        if source == CONTRACTS {
            expected.push(("Batch::replace".to_owned(), mode));
        }
        expected.push(("copy_amount".to_owned(), mode));
        assert_eq!(plan(source, None).unwrap(), expected);
        let scratch = verificable::Workspace::create(None).unwrap();
        let keep = scratch.dir().join("proof");
        let verifier = Verifier {
            timeout: Duration::ZERO,
            keep: Some(keep.clone()),
            ..Verifier::default()
        };
        assert!(matches!(
            verifier.verify_selected(source, None),
            Err(Error::Timeout("hax"))
        ));
        let extracted = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
        assert_eq!(extracted.matches("pub struct Slot").count(), 1);
        assert_eq!(extracted.matches("pub struct Batch").count(), 1);
        assert!(extracted.contains("let result = self::copy_amount(&mut arg0, &arg1);"));
        assert!(extracted.contains("(result, arg0, arg1)"));
        for t in inventory.targets {
            let item = &source[t.start..t.end];
            if t.method.is_some() {
                assert_eq!(t.types, ["Slot", "Batch"]);
            } else {
                assert_eq!(t.extracted, "copy_amount");
                assert!(extracted.contains(item));
            }
            assert!(extracted.contains(&item[item.find("pub fn").unwrap()..]));
        }
    }
}

#[test]
fn borrowed_places_have_independent_permissions() {
    for source in [
        SHIFT,
        "fn second(a: &u8, b: &u8) -> u8 { *b }",
        "fn copy(src: &u64, dst: &mut u64) -> u64 { *dst = *src; *dst }",
        "fn set(a: &mut bool, b: &mut u16, v: u16) -> bool { *b = v; *a }",
        "fn pick(a: &u32, b: &u32, which: bool) -> u32 { if which { *a } else { *b } }",
    ] {
        let mode = verificable::verification_mode(source).unwrap();
        assert_eq!(plan(source, None).unwrap()[0].1, mode);
    }
    for source in [
        "fn f(a: &'static u8, b: &u8) -> u8 { *a }",
        "fn f<'a>(a: &'a u8, b: &'a mut u8) -> u8 { *b = *a; *b }",
        "fn f(a: &mut u8, b: &'_ u8) -> u8 { *b }",
        "fn f(a: &mut u8, b: &&u8) -> u8 { **b }",
        "fn f(a: &mut u8, b: &mut &mut u8) -> u8 { **b }",
        "fn f(a: &mut u8, b: &u8) -> &u8 { b }",
        "fn f(a: &mut u8, b: &u8) -> u8 { let c = &mut *a; *c }",
        "fn f(a: &mut u8, b: &u8) -> u8 { let c = b; *c }",
        "fn f(a: &mut u8, b: &u8) -> u8 { let b = *a; b }",
        "fn f(a: &mut u8, b: &u8) -> u8 { *b = 1; *a }",
        "fn f(a: &mut u8, b: &u8) -> u8 { *a = b; *a }",
        "fn f(a: &mut u8, b: &u8) -> u8 { call(a, b) }",
        "fn f(a: &mut u8, a: &u8) -> u8 { *a }",
        "fn f(a_future: &u8, a: &mut u8) -> u8 { *a }",
        "fn f(a: &mut u8, a_future: &u8) -> u8 { *a }",
        "fn f(a: &u8, b: &mut u8, b_future: u8) -> u8 { *a }",
        "fn f(a: &u8, future: &mut u8) -> u8 { *a }",
        "fn f(a: &u8, x: u8, b: &mut u8) -> u8 { *b = *a; x }",
    ] {
        assert!(plan(source, None).is_err(), "{source}");
        assert!(verificable::verification_mode(source).is_err(), "{source}");
    }
}

#[test]
fn the_scan_explains_untracked_borrows() {
    let mut args = String::new();
    for i in 0..128 {
        args.push_str(&format!("arg{i}: &u8, "));
    }
    assert!(plan(&format!("fn f({args}) -> u8 {{ *arg0 }}"), None).is_ok());
    for source in [
        format!("fn f({args}alias: &u8) -> u8 {{ *arg0 }}"),
        "fn f(a: &mut u8, b: &'static u8) -> u8 { *a }".into(),
        "fn f(a: &mut u8, b: &u8) -> u8 { let c = &mut *a; *c }".into(),
        "fn f(a: &mut u8, b: &u8) -> &u8 { b }".into(),
    ] {
        let inventory = scan(&source, None).unwrap();
        assert!(inventory.targets.is_empty());
        let reason = &inventory.excluded[0].reason;
        for term in [
            "128",
            "elided lifetimes",
            "exclusive",
            "Reborrows",
            "escaping references",
        ] {
            assert!(reason.contains(term), "{reason}");
        }
    }
}

#[test]
fn each_future_must_refer_to_a_mutable_input_without_capture() {
    for source in [
        SHIFT.replace("*future(right)", "*future(src)"),
        SHIFT.replace("*future(right)", "right_future"),
        SHIFT.replace("*future(left)", "*future(unknown)"),
        SHIFT.replace("|r|", "|right_future|"),
        SHIFT.replace("|r|", "|src|"),
        SHIFT.replace("let old = *left;", "let old = *future(left);"),
        SHIFT.replace("r == *left", "{ *right = *src; r == *left }"),
        format!("#[hax_lib::requires(*src != 0)]{SHIFT}"),
        format!("use other::future;{SHIFT}"),
    ] {
        assert!(plan(&source, Some("shift")).is_err(), "{source}");
        assert!(plan(&source, None).is_err(), "{source}");
    }
    for declaration in ["use external::future;", "fn future(x: u8) -> u8 { x }"] {
        let source = format!("{declaration}\n{CONTRACTS}");
        let inventory = scan(&source, None).unwrap();
        assert!(
            inventory
                .excluded
                .iter()
                .any(|e| e.name == "Batch::replace" && e.reason.contains("shadows future(self)"))
        );
        assert!(inventory.targets.iter().any(|t| t.name == "Batch::amount"));
    }
}

#[test]
fn nested_paths_resolve_each_parent_and_the_leaf_type() {
    let source = "struct Batch { row: Row, backup: Wide }
        struct Row { slot: Slot, other: Slot }
        struct Slot { value: u8 }
        struct Wide { value: u16 }
        #[hax_lib::attributes] impl Batch {
            #[hax_lib::ensures(|r| r == self.row.slot.value && self.backup.value <= 65535u16)]
            pub fn amount(&self) -> u8 { self.row.slot.value }
        }";
    let inventory = scan(source, None).unwrap();
    assert!(inventory.blockers.is_empty(), "{inventory:?}");
    assert_eq!(inventory.targets[0].types, ["Slot", "Row", "Wide", "Batch"]);
    for invalid in [
        source.replace("65535u16", "65535u32"),
        source.replace("self.row.slot.value", "self.row.missing.value"),
        source.replace("self.row.slot.value", "self.row.slot"),
        source.replace("self.row.slot.value", "self.backup.value"),
        source.replace("self.row.slot.value", "self.row.other.value.more"),
        source.replace("self.row.slot.value", "self.row.0.value"),
        source.replace("self.row.slot.value", "future(self).row.slot.value"),
        source.replace("self.row.slot.value", "self.row.slot.value()"),
        source.replace("struct Slot { value: u8 }", "type Slot = Wide;"),
        source.replace("struct Slot", "#[cfg(test)] struct Slot"),
        source.replace("slot: Slot", "slot: &'static Slot"),
        source.replace("slot: Slot", "slot: Batch"),
        source.replace("slot: Slot", "slot: Row"),
        source.replace(
            "struct Slot { value: u8 }",
            "enum Tag { A } struct Slot { value: u8, tag: Tag }",
        ),
        source.replace("struct Batch {", "enum Tag { A } struct Batch { tag: Tag,"),
        source.replace("struct Slot { value: u8 }", "struct Slot(u8);"),
        format!("struct r#Slot {{ value: u8 }} {source}"),
        format!("struct Slot {{ value: u8 }} {source}"),
    ] {
        assert!(plan(&invalid, Some("Batch::amount")).is_err(), "{invalid}");
        assert!(plan(&invalid, None).is_err(), "{invalid}");
    }
}

#[test]
fn a_nested_type_can_also_own_a_method_named_like_its_field() {
    let source = format!(
        "#[derive(Debug)] {ORIGINAL}\nimpl Slot {{ pub fn value(&self) -> u8 {{ self.value }} }}"
    );
    let inventory = scan(&source, None).unwrap();
    assert_eq!(inventory.scope, Scope::File);
    assert!(inventory.blockers.is_empty(), "{inventory:?}");
    assert!(inventory.excludes_debug);
    assert_eq!(inventory.targets[0].types, ["Slot", "Batch"]);
    assert_eq!(inventory.targets[0].method.as_deref(), Some("Batch.amount"));
    assert_eq!(inventory.targets[2].types, ["Slot"]);
    assert_eq!(
        inventory.targets[2].method.as_deref(),
        Some("Slot.impl.value")
    );

    let reserved = ORIGINAL.replace("value", "mk");
    let inventory = scan(&reserved, Some("Batch::amount")).unwrap();
    assert!(inventory.blockers.iter().any(|b| b.contains("Slot::mk")));
}

#[test]
fn short_declarations_cannot_expand_to_unbounded_receiver_state() {
    for (levels, fanout, reason) in [(24, false, "struct levels"), (8, true, "scalar fields")] {
        let mut source = String::from("struct T0 { n: u8 }\n");
        for i in 0..levels {
            let second = if fanout {
                format!(", other: T{i}")
            } else {
                String::new()
            };
            source.push_str(&format!("struct T{} {{ cell: T{i}{second} }}\n", i + 1));
        }
        source.push_str(&format!("impl T{levels} {{ fn get(&self) -> u8 {{ 0 }} }}"));
        let inventory = scan(&source, None).unwrap();
        assert!(inventory.targets.is_empty());
        assert!(
            inventory.excluded.iter().any(|e| e.reason.contains(reason)),
            "{inventory:?}"
        );
    }
}

#[cfg(not(windows))]
mod lean {
    use super::*;
    use serde_json::Value;
    use std::process::Command;

    // Keep one extraction at a time, including all three kernel replay logs.
    fn run(source: &str, target: Option<&str>, expected: i32) -> Value {
        eprintln!(
            "Checking {} with fresh hax and Lean",
            target.unwrap_or("the file")
        );
        let dir = verificable::Workspace::create(None).unwrap();
        fs::write(dir.dir().join("borrow.rs"), source).unwrap();
        let mut cli = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        cli.current_dir(dir.dir()).args([
            "verificable",
            "--fresh",
            "--json",
            "--inspect",
            "--keep",
            "proof",
        ]);
        if let Some(target) = target {
            cli.args(["--function", target]);
        }
        let out = cli.arg("borrow.rs").output().unwrap();
        if out.status.code() != Some(expected) {
            for file in ["correspondence.log", "prove.log", "audit.log"] {
                if let Ok(log) = fs::read_to_string(dir.dir().join("proof").join(file)) {
                    eprintln!("{file}\n{log}");
                }
            }
        }
        assert_eq!(out.status.code(), Some(expected), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["exit_code"], expected);
        assert_eq!(report["incremental"]["mode"], "refresh");
        assert_eq!(report["incremental"]["reused_theorems"], 0);
        let proof = dir.dir().join("proof");
        let read = |name: &str| fs::read_to_string(proof.join(name)).unwrap();
        let extracted = read("src/lib.rs");
        let correspondence = read("correspondence.log");
        for row in report["targets"].as_array().unwrap() {
            let start = row["start"].as_u64().unwrap() as usize;
            let end = row["end"].as_u64().unwrap() as usize;
            let item = &source[start..end];
            assert!(extracted.contains(&item[item.find("pub fn").unwrap()..]));
            let name = row["extracted"].as_str().unwrap();
            for suffix in ["", ".post"] {
                let line = format!("VERIFICABLE RELATED subject.{name}{suffix}");
                assert!(
                    correspondence.lines().any(|s| s == line),
                    "{correspondence}"
                );
            }
        }
        let code = read("proofs/lean/Correspondence.lean");
        if let Some(target) = target {
            assert_eq!(report["status"], "open_goals");
            assert_eq!(report["verified"], false);
            assert_eq!(report["replayed"], 0);
            // Check exactly which returned or stored value disagrees with
            // the unchanged postcondition in each faulty source model.
            let (actual, required) = match target {
                "Batch::amount" => ("RustM.ok (v1)", "p0 = v0"),
                "copy_amount" => ("RustM.ok (v1, v0)", "p0.2 = v1"),
                "Batch::replace" => ("RustM.ok (t0, v2, v2)", "p0.2.2 = v1"),
                _ => unreachable!(),
            };
            assert!(code.contains(actual) && code.contains(required));
            let goals = report["open_goals"]["obligations"].as_array().unwrap();
            assert_eq!(goals.len(), 1);
            assert_eq!(goals[0]["target"], target);
            assert_eq!(goals[0]["kind"], "spec");
            assert!(report["inspection"].is_null());
        } else {
            assert_eq!(report["file_verified"], true);
            let count = report["targets"].as_array().unwrap().len();
            assert_eq!(report["theorems"].as_array().unwrap().len(), count);
            assert_eq!(report["replayed"], count);
            assert_eq!(report["incremental"]["replayed_now"], count);
            for (log, module) in [
                ("correspondence-replay.log", "Correspondence"),
                ("spec-replay.log", "Check"),
                ("replay.log", "VerificableProof"),
            ] {
                assert_eq!(read(log).trim(), format!("replaying {module}"));
            }
            assert!(code.contains("theorem «copy_amount».after_eq"));
            assert!(code.contains("RustM.ok (p0.1, p0.2, v1)"));
            if source.contains("pub fn shift") {
                assert!(code.contains("theorem «shift».after_eq"));
                assert!(code.contains("RustM.ok (p0.1, p0.2.1, v1, p0.2.2)"));
            }
            assert!(read("audit.log").contains("VERIFICABLE OBSERVED subject.copy_amount"));
            let declarations = report["inspection"]["declarations"].as_array().unwrap();
            let observed = declarations
                .iter()
                .find(|r| r["name"] == "Verificable.Source.copy_amount.after_eq")
                .unwrap();
            assert_eq!(observed["role"], "source_borrows_eq");
            assert!(
                observed["dependencies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d == "subject._verificable_after_copy_amount")
            );
        }
        eprintln!("{} with {} replays", report["status"], report["replayed"]);
        report
    }

    #[test]
    #[ignore = "runs fresh hax extraction and Lean replays, including negative controls"]
    fn original_contracts_and_independent_failures() {
        for (source, mode) in [(ORIGINAL, "panic-freedom"), (&annotated(), "contracts")] {
            let report = run(source, None, 0);
            assert_eq!(report["replayed"], 2);
            assert_eq!(report["theorems"][0]["target"], "Batch::amount");
            assert_eq!(report["theorems"][1]["target"], "copy_amount");
            for proof in report["theorems"].as_array().unwrap() {
                assert_eq!(proof["mode"], mode);
            }
        }
        let report = run(&format!("{CONTRACTS}\n{SHIFT}"), None, 0);
        assert_eq!(report["replayed"], 4);
        let declarations = report["inspection"]["declarations"].as_array().unwrap();
        let amount = declarations
            .iter()
            .find(|r| r["name"] == "subject.Batch.amount")
            .unwrap();
        let deps = amount["dependencies"].as_array().unwrap();
        assert!(deps.iter().any(|d| d == "subject.Batch.slot"));
        assert!(deps.iter().any(|d| d == "subject.Slot.value"));
        assert!(!deps.iter().any(|d| d == "subject.Batch.other"));
        let layout = declarations
            .iter()
            .find(|r| r["role"] == "source_layout")
            .unwrap();
        assert!(
            layout["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d == "subject.Batch.other")
        );

        for (name, source, _) in faults() {
            run(&source, Some(name), 1);
        }
    }
}
