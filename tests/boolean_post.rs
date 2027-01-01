//! Boolean postconditions with a checked, short-circuited remainder.
use verificable::{plan, scan};

const MULTIPLE: &str = "#[hax_lib::ensures(|r| r == (y == 0 || x % y == 0))]
pub fn multiple(x: u8, y: u8) -> bool { y == 0 || x % y == 0 }";

#[test]
fn reports_only_the_guarded_result_equality_at_its_original_offsets() {
    let source = format!(
        "\u{feff}// x ≥ 0\r\n{MULTIPLE}\r\n{}",
        include_str!("../cases/packet.rs")
    );
    let plan = scan(&source, None).unwrap();
    assert!(plan.blockers.is_empty());
    assert_eq!(plan.targets.len(), 3);
    let first = &plan.targets[0];
    assert_eq!(&source[first.start..first.end], MULTIPLE);
    assert!(first.normalized_postcondition);
    assert!(
        plan.targets[1..]
            .iter()
            .all(|t| !t.normalized_postcondition)
    );
}

#[test]
fn extraction_cannot_turn_an_ambiguous_name_into_a_scalar_binding() {
    for item in [
        "const r: bool = false;",
        "use values::DIVISOR as y;",
        "type bool = Custom;",
        "type u8 = Custom;",
    ] {
        let source = format!("{item}\n{MULTIPLE}");
        assert!(plan(&source, Some("multiple")).is_err(), "{item}");
    }
}

#[cfg(not(windows))]
#[test]
#[ignore = "runs two fresh hax extractions and Lean checks"]
fn proves_the_original_equality_and_rejects_a_different_remainder() {
    use serde_json::Value;
    use std::{fs, process::Command};

    // At (2, 1) the function returns true, but the changed predicate requires false.
    let wrong = MULTIPLE.replacen("x % y == 0", "x % y == 1", 1);
    for (source, code) in [(wrong.as_str(), 1), (MULTIPLE, 0)] {
        let scratch = verificable::Workspace::create(None).unwrap();
        let path = scratch.dir().join("input.rs");
        let keep = scratch.dir().join("proof");
        fs::write(&path, source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["--fresh", "--inspect", "--json", "--keep"])
            .arg(&keep)
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), source);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let row: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(row["exit_code"], code);
        assert_eq!(row["targets"][0]["normalized_postcondition"], true);
        assert_eq!(row["verified"], code == 0);
        assert_eq!(row["file_verified"], code == 0);
        let copy = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
        let (post, body) = copy.split_once('\n').unwrap();
        assert_eq!(body, source.split_once('\n').unwrap().1);
        assert_eq!(post.matches("x % y").count(), 1);
        let related = fs::read_to_string(keep.join("correspondence.log")).unwrap();
        assert!(related.contains("VERIFICABLE RELATED subject.multiple.post"));
        if code == 1 {
            assert_eq!(row["status"], "open_goals");
            assert_eq!(row["replayed"], 0);
            assert!(row.get("inspection").is_none());
            assert!(!keep.join("audit.log").exists());
            continue;
        }
        assert_eq!(row["replayed"], 1);
        assert_eq!(row["theorems"][0]["name"], "subject.multiple.spec.proof");
        let declarations = row["inspection"]["declarations"].as_array().unwrap();
        let claim = |role: &str| declarations.iter().find(|d| d["role"] == role).unwrap();
        for role in [
            "source_post_eq",
            "source_correct",
            "semantic_body_iff",
            "semantic_post_iff",
            "semantic_correct",
        ] {
            assert_eq!(claim(role)["target"], "multiple");
        }
        // The independent semantics still reads the original equality.
        let dependencies = claim("semantic_post")["dependencies"].as_array().unwrap();
        for name in [
            "Verificable.Semantics.Bin.beq",
            "Verificable.Semantics.Expr.or",
            "Verificable.Semantics.Bin.rem",
        ] {
            assert!(dependencies.iter().any(|d| d == name), "{name}");
        }
    }
}
