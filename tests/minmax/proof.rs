// Run with cargo test --test minmax -- --ignored --nocapture.
// Keep these cases sequential. Each invocation uses an empty subject workspace.
use super::{OVERFLOWS, PRICE};
use serde_json::Value;
use std::{fs, path::Path, process::Command};
use verificable::Workspace;

fn verify(
    source: &str,
    root: Option<&str>,
    expected: &[&str],
    inspect: impl FnOnce(&Path, &Value),
) {
    let scratch = Workspace::create(None).unwrap();
    let input = scratch.dir().join("input.rs");
    let evidence = scratch.dir().join("evidence");
    fs::write(&input, source).unwrap();
    let mut cli = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cli.args([
        "verificable",
        "--json",
        "--fresh",
        "--timeout",
        "900",
        "--keep",
    ])
    .arg(&evidence);
    if let Some(name) = root {
        cli.args(["--function", name]);
    }
    let output = cli.arg(&input).output().unwrap();
    let ok = !expected.is_empty();
    assert_eq!(output.status.code(), Some(i32::from(!ok)), "{output:?}");
    assert_eq!(fs::read_to_string(&input).unwrap(), source);
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["verified"], ok, "{result}");
    assert_eq!(result["incremental"]["mode"], "refresh");
    assert_eq!(result["incremental"]["reused_theorems"], 0);
    assert_eq!(result["incremental"]["replayed_now"], expected.len());
    assert_eq!(result["replayed"], expected.len());
    let theorems = result["theorems"].as_array().unwrap();
    assert_eq!(theorems.len(), expected.len());
    if ok {
        let audit = fs::read_to_string(evidence.join("audit.log")).unwrap();
        for name in expected {
            let t = theorems.iter().find(|t| t["target"] == *name).unwrap();
            assert_eq!(
                t["correspondence"]["body"],
                format!("Verificable.Source.{name}.body_eq")
            );
            assert_eq!(
                t["correspondence"]["post"],
                format!("Verificable.Source.{name}.post_eq")
            );
            assert_eq!(
                t["correspondence"]["spec"],
                format!("subject.{name}.spec.correspondence")
            );
            assert!(audit.contains(&format!("VERIFICABLE CHECKED subject.{name}.spec.proof ")));
            for kind in ["SPEC", "CORRESPONDENCE"] {
                assert!(
                    audit
                        .lines()
                        .any(|line| line == format!("VERIFICABLE {kind} subject.{name}"))
                );
            }
        }
        for (log, module) in [
            ("minmax-replay", "Subject.Assumptions.FunsExternal"),
            ("correspondence-replay", "Correspondence"),
            ("spec-replay", "Check"),
            ("replay", "VerificableProof"),
        ] {
            let replay = fs::read_to_string(evidence.join(format!("{log}.log"))).unwrap();
            assert_eq!(replay.trim(), format!("replaying {module}"));
        }
    } else {
        assert_eq!(result["status"], "open_goals");
        assert_eq!(result["error"]["stage"], "prove");
    }
    inspect(&evidence, &result);
}

fn functions(dir: &Path) -> String {
    fs::read_to_string(dir.join("proofs/lean/Subject/Extraction/Funs.lean")).unwrap()
}

#[test]
#[ignore = "requires the pinned hax and Lean toolchains"]
fn replay_real_extractions_and_leave_bad_contracts_open() {
    for (root, names) in [
        ("cap", &["cap"][..]),
        ("quote", &["cap", "price", "quote"][..]),
    ] {
        eprintln!("Checking {root} with fresh proofs");
        verify(PRICE, Some(root), names, |dir, _| {
            let copy = fs::read_to_string(dir.join("src/lib.rs")).unwrap();
            assert!(copy.contains("n.min(10)"));
            assert!(functions(dir).contains("core.U8.Insts.CoreCmpOrd.min n 10#u8"));
            if root == "quote" {
                let audit = fs::read_to_string(dir.join("audit.log")).unwrap();
                assert!(audit.contains("VERIFICABLE CALL subject.price subject.cap 0"));
                assert!(audit.contains("VERIFICABLE CALL subject.quote subject.price 0"));
            }
        });
    }

    eprintln!("Checking all widths, signed extrema and ordered arithmetic");
    verify(
        concat!(include_str!("operands.rs"), "\n", include_str!("widths.rs")),
        None,
        &[
            "lower", "higher", "extremes", "checked", "raised", "lower16", "higher32", "digit64",
            "signed",
        ],
        |dir, _| {
            let extracted = functions(dir);
            assert!(extracted.contains("core.I8.Insts.CoreCmpOrd.min x 127#i8"));
            assert!(extracted.contains("core.I8.Insts.CoreCmpOrd.max i (-128)#i8"));
            let original = fs::read_to_string(dir.join("proofs/lean/Correspondence.lean")).unwrap();
            for (name, method) in [("checked", "min"), ("raised", "max")] {
                let body = original
                    .split_once(&format!("def «{name}».body"))
                    .unwrap()
                    .1
                    .split_once("theorem")
                    .unwrap()
                    .0;
                assert_eq!(body.matches("Source.add").count(), 1);
                assert_eq!(body.matches("Source.sub").count(), 1);
                assert!(body.find("Source.add").unwrap() < body.find("Source.sub").unwrap());
                assert!(body.find("Source.sub").unwrap() < body.find("if t1 < t0").unwrap());
                assert!(extracted.contains(&format!("let i ← x + 1#u8\n  let i1 ← y - 1#u8\n  core.U8.Insts.CoreCmpOrd.{method} i i1")));
            }
        },
    );

    for replacement in ["n.max(10)", "n.min(11)"] {
        eprintln!("Checking the counterexample for {replacement}");
        let changed = PRICE.replace("n.min(10)", replacement);
        verify(&changed, Some("quote"), &[], |dir, result| {
            assert!(
                fs::read_to_string(dir.join("src/lib.rs"))
                    .unwrap()
                    .contains(replacement)
            );
            let obligations = result["open_goals"]["obligations"].as_array().unwrap();
            assert!(obligations.iter().any(|o| o["target"] == "cap"
                && o["path"] == serde_json::json!(["quote", "price", "cap"])));
        });
    }
    eprintln!("Checking failures in the receiver and the argument");
    verify(OVERFLOWS, None, &[], |_, result| {
        let obligations = result["open_goals"]["obligations"].as_array().unwrap();
        for name in ["left", "right"] {
            assert!(obligations.iter().any(|o| o["target"] == name));
        }
    });
}
