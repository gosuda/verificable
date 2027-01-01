//! Mutate one row of a valid multi-function protocol. These synthetic records
//! only test the Rust checks. The Linux integration uses real hax and Lean.
use super::*;
use crate::input;
use proptest::{collection::vec, prelude::*, test_runner::RngSeed};

#[derive(Debug)]
struct Row {
    name: String,
    arity: usize,
    pre: bool,
    goals: usize,
    axioms: &'static str,
}

fn files() -> impl Strategy<Value = Vec<Row>> {
    let fields = (any::<u16>(), 1..4usize, any::<bool>(), 1..5usize, 0..4usize);
    vec(fields, 2..7).prop_map(|rows| {
        rows.into_iter()
            .enumerate()
            .map(|(i, (id, arity, pre, goals, ax))| Row {
                name: format!("f{i}_{id}"),
                arity,
                pre,
                goals,
                axioms: [
                    "",
                    "Quot.sound",
                    "propext,Classical.choice",
                    "Classical.choice,Quot.sound,propext",
                ][ax],
            })
            .collect()
    })
}

impl Row {
    fn source(&self) -> String {
        let args = (0..self.arity)
            .map(|n| format!("x{n}: u8"))
            .collect::<Vec<_>>()
            .join(", ");
        let pre = if self.pre {
            "#[hax_lib::requires(x0 < 255)]\n"
        } else {
            ""
        };
        format!(
            "{pre}#[hax_lib::ensures(|r| r >= x0)]\nfn {}({args}) -> u8 {{ x0 }}\n",
            self.name
        )
    }

    fn obligation(&self) -> String {
        let vars = (0..self.arity)
            .map(|n| format!("x{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        let name = &self.name;
        format!(
            "@[spec]\ntheorem {name}.spec.proof ({vars} : Std.U8) : {name}.spec {vars}\n  := by sorry\n"
        )
    }
}

fn replace(records: &[String], index: usize, value: String) -> String {
    let mut changed = records.to_vec();
    changed[index] = value;
    changed.concat()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        rng_seed: RngSeed::Fixed(0x766572696679),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_function_needs_its_own_contract_and_obligation(rows in files(), selector in any::<usize>()) {
        let i = selector % rows.len();
        let j = (i + 1) % rows.len();
        let source: Vec<_> = rows.iter().map(Row::source).collect();
        let obligations: Vec<_> = rows.iter().map(Row::obligation).collect();
        let targets = input::parse(&source.join("\n// harmless comment\n")).unwrap().targets;
        prop_assert_eq!(targets.len(), rows.len());
        for (row, target) in rows.iter().zip(&targets) {
            prop_assert_eq!((&row.name, row.arity, row.pre), (&target.name, target.arity, target.requires));
        }
        let reversed: String = obligations.iter().rev().cloned().collect();
        let (proof, audit) = scripts(&targets, &reversed).unwrap();
        prop_assert_eq!(proof.matches("using \"vrml\"").count(), rows.len());
        for row in &rows {
            let name = &row.name;
            let declaration = format!("theorem {name}.spec.proof ");
            let request = format!("`subject.{name} {} {}", row.arity, row.pre);
            prop_assert!(proof.contains(&declaration));
            prop_assert!(audit.contains(&request));
        }
        let no_contract = source[i].replace("#[hax_lib::ensures(|r| r >= x0)]", "");
        for bad in [no_contract, source[j].clone(), source[i].replace("ensures", "unsupported")] {
            prop_assert!(input::parse(&replace(&source, i, bad)).is_err());
        }
        for bad in [
            String::new(),
            obligations[j].clone(),
            obligations[i].replace(&rows[i].name, "wrong"),
            obligations[i].replace("by sorry", "by trivial"),
        ] {
            prop_assert!(scripts(&targets, &replace(&obligations, i, bad)).is_err());
        }
        // Same number of declarations and attributes, but one has two spec
        // attributes and another has none.
        let mut shifted = obligations;
        shifted[i] = shifted[i].replace("@[spec]\n", "");
        shifted[j].insert_str(0, "@[spec]\n");
        prop_assert!(scripts(&targets, &shifted.concat()).is_err());
    }

    #[test]
    fn require_named_positive_goals_and_approved_dependencies(rows in files(), selector in any::<usize>()) {
        let i = selector % rows.len();
        let j = (i + 1) % rows.len();
        let targets: Vec<_> = rows.iter().map(|row| Target {
            name: row.name.clone(), arity: row.arity, requires: row.pre,
            borrow_observer: false,
            scalar_loop: None,
            precondition: if row.pre {
                crate::Precondition::Unknown("synthetic obligation".into())
            } else {
                crate::Precondition::Absent
            },
        }).collect();
        let goals: Vec<_> = rows.iter().map(|row|
            format!("VERIFICABLE GOALS {0} {1}\nVERIFICABLE CLOSED {0} hax_mvcgen 1 {1} vrml\n", row.name, row.goals)
        ).collect();
        let trace = "[vrml.ladder] discharged by grind\n".repeat(rows.iter().map(|r| r.goals).sum());
        let check = |name: &str, axioms: &str| format!(
            "VERIFICABLE CHECKED subject.{name}.spec.proof {axioms}\n\
             VERIFICABLE SPEC subject.{name}\n\
             VERIFICABLE CORRESPONDENCE subject.{name}\n"
        );
        let checks: Vec<_> = rows.iter().map(|row| check(&row.name, row.axioms)).collect();
        let log = format!("trace\n{}{}", goals.join("\n"), trace);
        let audit: String = checks.iter().rev().cloned().collect();
        let audited = || checked(Mode::Contracts, &targets, &log, &audit).unwrap()
            .correspondence_replayed("replaying Correspondence\n", "replaying Check\n").unwrap();
        let marker = "replaying VerificableProof\n";
        let report = audited().replayed(Ok(marker.to_owned())).unwrap();
        prop_assert_eq!(report.theorems.len(), rows.len());
        for (row, proof) in rows.iter().zip(&report.theorems) {
            prop_assert_eq!(&proof.name, &format!("subject.{}.spec.proof",row.name));
            prop_assert_eq!(proof.conditions, row.goals);
            prop_assert_eq!(proof.axioms.join(","), row.axioms);
        }
        prop_assert!(checked(Mode::Contracts, &targets, &goals.concat(), &audit).is_err());
        let name = &rows[i].name;
        for bad in [
            Ok(String::new()),
            Ok(marker.repeat(2)),
            Ok(format!("replaying {name}\n")),
            Ok(format!("{marker}error: replay failed for {name}\n")),
            Err(Error::Timeout("replay")),
        ] {
            prop_assert!(audited().replayed(bad).is_err());
        }
        #[cfg(unix)]
        {
            use std::{os::unix::process::ExitStatusExt, process::ExitStatus};
            let failure = Error::Tool {
                stage: "replay", status: ExitStatus::from_raw(1 << 8), diagnostic: marker.into(),
            };
            prop_assert!(audited().replayed(Err(failure)).is_err());
        }
        for bad in [
            String::new(),
            goals[j].clone(),
            goals[i].replace(name, "wrong"),
            format!("VERIFICABLE GOALS {name} 0\n"),
        ] {
            prop_assert!(checked(Mode::Contracts, &targets, &(replace(&goals, i, bad) + &trace), &audit).is_err());
        }
        for bad in [
            String::new(),
            checks[j].clone(),
            checks[i].replace(name, "wrong"),
            checks[i].replace(&format!("SPEC subject.{name}"), "SPEC subject.wrong"),
            checks[i].replace(&format!("CORRESPONDENCE subject.{name}"), "CORRESPONDENCE subject.wrong"),
            checks[i].replace(&format!("VERIFICABLE SPEC subject.{name}\n"), ""),
            checks[i].replace(&format!("VERIFICABLE CORRESPONDENCE subject.{name}\n"), ""),
            format!("{}VERIFICABLE SPEC subject.{name}\n", checks[i]),
            format!("{}VERIFICABLE CORRESPONDENCE subject.{name}\n", checks[i]),
            check(name, "propext,sorryAx"),
            check(name, &format!("untrusted.{name}")),
        ] {
            prop_assert!(checked(Mode::Contracts, &targets, &log, &replace(&checks, i, bad)).is_err());
        }
    }

    #[test]
    fn every_part_of_the_correspondence_must_have_a_unique_positive_record(
        rows in files(), selector in any::<usize>()
    ) {
        use crate::correspondence::compiled;
        let src: String = rows.iter().map(Row::source).collect();
        let targets = input::parse(&src).unwrap().targets;
        let mut proofs = Vec::new();
        for row in rows.iter().rev() {
            let record = |part: &str| format!("VERIFICABLE RELATED subject.{}{part}\n", row.name);
            proofs.extend([record(""), record(".post")]);
            if row.pre {
                proofs.push(record(".pre"));
            }
        }
        prop_assert!(compiled(&targets, &proofs.concat()).is_ok());
        prop_assert!(compiled(&[], "").is_err());
        let i = selector % proofs.len();
        for bad in [
            String::new(),
            proofs[i].repeat(2),
            proofs[(i + 1) % proofs.len()].clone(),
            proofs[i].replace("subject.", "subject.other_"),
            proofs[i].replace("RELATED", "MISMATCH"),
        ] {
            prop_assert!(compiled(&targets, &replace(&proofs, i, bad)).is_err());
        }
    }
}
