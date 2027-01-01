//! Relate the post-call reads of a Rust caller to the original body.
//! The result comes first, followed by every borrowed place in parameter
//! order. A shared place must give its initial value. A writable place
//! must give the correct projection of the extracted result.
use super::Model;
use std::fmt::Write;

pub(super) fn observe(script: &mut String, name: &str, model: &Model<'_>) -> bool {
    let borrowed = model
        .bindings
        .iter()
        .take_while(|(key, _, _)| key.starts_with('*'));
    let count = borrowed.clone().count();
    if count < 2 || count == model.writes.len() {
        return false;
    }
    let mut values = vec![model.post_result.as_str()];
    for (key, _, input) in borrowed {
        values.push(match model.writes.iter().position(|place| place == key) {
            Some(i) => &model.post_bindings[i].2,
            None => input,
        });
    }
    let args = (0..model.inputs.len())
        .map(|i| format!("v{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let outputs = values.join(", ");
    let observer = format!("_root_.subject._verificable_after_{name}");
    writeln!(
        script,
        r#"
theorem «{name}».after_eq : {observer} =
    fun {args} => Aeneas.Std.bind («{name}».body {args}) (fun p0 => RustM.ok ({outputs})) := by
  rw [← «{name}».body_eq]
  rfl"#
    )
    .unwrap();
    true
}

#[cfg(test)]
mod tests {
    use crate::{
        correspondence::{audited, script},
        input::parse,
    };

    const SOURCE: &str = "
        fn copy(src: &u8, dst: &mut u8, extra: &u8, x: u8) -> u8 { *dst = *src; x }
        fn swap(a: &mut u8, b: &mut u8) -> u8 { let old = *a; *a = *b; *b = old; old }
        fn read(a: &u8, b: &u8) -> u8 { *b }";

    #[test]
    fn observation_agrees_with_the_original_signature() {
        let mut input = parse(SOURCE).unwrap();
        let proof = script(SOURCE, &input, &[]).unwrap();
        assert!(
            proof.contains("«copy».body v0 v1 v2 v3) (fun p0 => RustM.ok (p0.1, v0, p0.2, v2))")
        );
        assert!(proof.contains("«read».body v0 v1) (fun p0 => RustM.ok (p0, v0, v1))"));
        assert!(!proof.contains("«swap».after_eq"));
        assert!(!input.source.contains("_verificable_after_swap"));
        for i in 0..input.targets.len() {
            input.targets[i].borrow_observer ^= true;
            assert!(script(SOURCE, &input, &[]).is_err());
            input.targets[i].borrow_observer ^= true;
        }
    }

    #[test]
    fn require_one_audit_record_per_observer() {
        let input = parse(SOURCE).unwrap();
        let log = "VERIFICABLE SPEC subject.copy
VERIFICABLE CORRESPONDENCE subject.copy
VERIFICABLE OBSERVED subject.copy
VERIFICABLE SPEC subject.swap
VERIFICABLE CORRESPONDENCE subject.swap
VERIFICABLE SPEC subject.read
VERIFICABLE CORRESPONDENCE subject.read
VERIFICABLE OBSERVED subject.read
";
        audited(&input.targets, log).unwrap();
        for bad in [
            log.replace("VERIFICABLE OBSERVED subject.copy\n", ""),
            log.replace("OBSERVED subject.copy", "OBSERVED subject.read"),
            format!("{log}VERIFICABLE OBSERVED subject.swap"),
            format!("{log}VERIFICABLE OBSERVED subject.copy"),
        ] {
            assert!(audited(&input.targets, &bad).is_err());
        }
    }
}
