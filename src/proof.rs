mod calls;
mod evidence;
mod open;

pub(crate) use open::open_goals;

// Only count tactics available in the exact Lean code bundled with the CLI.
pub(crate) const NATIVE_TACTICS: &[&str] = &[
    "grind",
    "omega",
    "simp_all",
    "simp_omega",
    "simp_grind",
    "simp_disch_omega",
    "split_ifs",
    "split_ifs_hyps",
    "split_clip_ifs",
    "guard_split",
    "clip_nlinarith",
    "nlinarith",
    "simp_nlinarith",
    "scalar_saturate",
];

use crate::{
    Error, Mode, Report, Selected, Theorem,
    input::{DirectCalls, Target},
};
use std::fmt::{self, Write};

fn indices(positions: &[usize]) -> String {
    positions
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

const PRELUDE: &str = r#"import Subject.Extraction
import Hax
import Vermilion.Obligations
import Audit
import SpecAudit
open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM ControlFlow Error
open Std.Do
set_option trace.vrml.ladder true
set_option maxHeartbeats 4000000
namespace subject
"#;

// Record the source lines as we emit each declaration, including loop
// proofs and the separate domain theorems. Never infer a plan from a log.
struct Region {
    label: String,
    theorem: usize,
    tactic: usize,
}

#[derive(Default)]
struct Script {
    text: String,
    lines: usize,
    regions: Vec<Region>,
}

impl Write for Script {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.text.push_str(text);
        self.lines += text.matches('\n').count();
        Ok(())
    }
}

impl Script {
    fn theorem(&mut self, label: &str, body: fmt::Arguments<'_>) {
        let theorem = self.lines + 1;
        writeln!(self, "{body}").unwrap();
        self.regions.push(Region {
            label: label.to_owned(),
            theorem,
            tactic: self.lines + 1,
        });
        writeln!(
            self,
            r#"  verificable_goals "{label}" => hax_mvcgen
    using "vrml""#
        )
        .unwrap();
    }
}

/// Use hax's theorem statements verbatim except for layout. Never infer a
/// replacement proposition from the Rust names or the example contracts.
pub(crate) fn scripts_for(
    targets: &[Target],
    template: &str,
    selected: &[Selected],
    direct_calls: &DirectCalls,
) -> Result<(String, String), Error> {
    let (script, audit) = generate(targets, template, selected, direct_calls)?;
    Ok((script.text, audit))
}

fn generate(
    targets: &[Target],
    template: &str,
    selected: &[Selected],
    direct_calls: &DirectCalls,
) -> Result<(Script, String), Error> {
    let graph = calls::Graph::new(targets, selected, direct_calls)?;
    let mut lines = template
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let theorem = |line: &str| line == "theorem" || line.starts_with("theorem ");
    let mut statements = Vec::new();
    while let Some(line) = lines.next() {
        if theorem(line) {
            return Err(Error::Evidence("hax theorem without @[spec]".into()));
        }
        if line != "@[spec]" {
            continue;
        }
        let Some(header) = lines.next().filter(|line| theorem(line)) else {
            return Err(Error::Evidence(
                "expected one hax theorem after @[spec]".into(),
            ));
        };
        let mut statement = header.to_owned();
        while !statement.contains(":=") {
            let Some(next) = lines.next() else {
                return Err(Error::Evidence("unterminated obligation".into()));
            };
            statement.push(' ');
            statement.push_str(next);
        }
        let Some(statement) = statement.strip_suffix(" := by sorry") else {
            return Err(Error::Evidence("unexpected hax proof template".into()));
        };
        statements.push(statement.to_owned());
    }
    if targets.is_empty()
        || statements.len() != targets.len()
        || template.matches(":= by sorry").count() != targets.len()
    {
        return Err(Error::Evidence(format!(
            "expected {} obligations, found {}",
            targets.len(),
            statements.len()
        )));
    }
    let mut script = Script::default();
    script.write_str(PRELUDE).unwrap();
    let mut audit = String::from(
        "import VerificableProof\nimport Audit\nimport SpecAudit\nimport Correspondence\nimport CorrespondenceAudit\n",
    );
    for (index, target) in targets.iter().enumerate() {
        let name = &target.name;
        let method = selected.get(index).and_then(|s| s.method.as_deref());
        let direct = direct_calls.get(name);
        let call = method.map_or_else(
            || graph.unfold(name),
            |path| format!(" _root_.subject.{path}"),
        );
        let prefix = format!("theorem {name}.spec.proof ");
        let escaped = format!("theorem «{name}».spec.proof ");
        let statement = statements
            .iter()
            .find(|line| line.starts_with(&prefix) || line.starts_with(&escaped))
            .ok_or_else(|| Error::Evidence(format!("missing hax obligation for {name}")))?;
        let pre = if target.requires {
            format!(" _root_.subject.{name}.pre")
        } else {
            String::new()
        };
        let loop_proof = if let Some(plan) = &target.scalar_loop {
            let extracted_loop = format!("{name}_loop");
            if !call.is_empty() || targets.iter().any(|t| t.name == extracted_loop) {
                return Err(Error::Evidence(format!(
                    "ambiguous loop extraction for {name}"
                )));
            }
            plan.proof(name, target.requires)
        } else {
            String::new()
        };
        writeln!(script).unwrap();
        script.theorem(
            name,
            format_args!(
                r#"{statement} := by
  unfold _root_.subject.{name}.spec _root_.subject.{name}{call}
  unfold _root_.subject.{name}.post{pre}{loop_proof}"#
            ),
        );
        writeln!(
            audit,
            r#"
#print axioms subject.{name}.spec.proof
run_cmd Verificable.audit `subject.{name} {0} {1}
run_cmd do
  Verificable.auditSpec `subject.{name} {0} {1}
  Verificable.auditCorrespondence `subject.{name} {1} {2}"#,
            target.arity,
            target.requires,
            method.is_some()
        )
        .unwrap();
        if let Some(path) = method {
            writeln!(
                audit,
                "run_cmd Verificable.auditCall `subject.{name} `subject.{path}"
            )
            .unwrap();
        } else if direct.is_some() {
            graph.obligations(target, &call, &mut script, &mut audit);
        } else if let Some(plan) = &target.scalar_loop {
            writeln!(audit, "{}", plan.audit(name)).unwrap();
        } else {
            writeln!(audit, "run_cmd Verificable.auditLeaf `subject.{name}").unwrap();
        }
    }
    script.write_str("\nend subject\n").unwrap();
    Ok((script, audit))
}

#[cfg(test)]
fn scripts(targets: &[Target], template: &str) -> Result<(String, String), Error> {
    scripts_for(targets, template, &[], &DirectCalls::new())
}

fn check_calls(
    selected: &[Selected],
    audit: &str,
    direct_calls: &DirectCalls,
) -> Result<(), Error> {
    let mut calls: Vec<_> = audit
        .lines()
        .filter(|l| {
            l.starts_with("VERIFICABLE METHOD ")
                || l.starts_with("VERIFICABLE CALL ")
                || l.starts_with("VERIFICABLE SITE ")
        })
        .collect();
    let mut expected = Vec::new();
    for item in selected {
        if let Some(method) = &item.method {
            expected.push(format!(
                "VERIFICABLE METHOD subject.{} subject.{method}",
                item.extracted
            ));
        }
    }
    for (caller, sites) in direct_calls {
        if let Some((helper, positions)) = calls::forwarding(sites) {
            expected.push(format!(
                "VERIFICABLE CALL subject.{caller} subject.{helper} {}",
                indices(positions)
            ));
        } else {
            for (i, site) in sites.iter().enumerate() {
                expected.push(format!(
                    "VERIFICABLE SITE subject.{caller} {i} subject.{}",
                    site.callee
                ));
            }
        }
    }
    calls.sort_unstable();
    expected.sort_unstable();
    if calls != expected {
        return Err(Error::Evidence("missing or unexpected call records".into()));
    }
    Ok(())
}

/// Checking the declarations is only an intermediate state. Replay the
/// source equalities, the spec assembly and the original contract proof
/// before turning this into a public verification report.
pub(crate) struct Audited(Report);

pub(crate) struct Related(Report);

impl Audited {
    pub(crate) fn correspondence_replayed(
        self,
        source: &str,
        specs: &str,
    ) -> Result<Related, Error> {
        if !source.lines().eq(["replaying Correspondence"])
            || !specs.lines().eq(["replaying Check"])
        {
            return Err(Error::Evidence(
                "missing or unexpected source correspondence replay".into(),
            ));
        }
        Ok(Related(self.0))
    }
}

impl Related {
    pub(crate) fn replayed(self, output: Result<String, Error>) -> Result<Report, Error> {
        if output?.trim() != "replaying VerificableProof" {
            return Err(Error::Evidence(
                "missing or unexpected Lean kernel replay".into(),
            ));
        }
        Ok(self.0)
    }
}

#[cfg(test)]
pub(crate) fn checked(
    mode: Mode,
    targets: &[Target],
    log: &str,
    audit: &str,
) -> Result<Audited, Error> {
    checked_with_calls(mode, targets, &[], &DirectCalls::new(), log, audit)
}

/// Require positive, per-declaration evidence in addition to the exit code.
pub(crate) fn checked_with_calls(
    mode: Mode,
    targets: &[Target],
    selected: &[Selected],
    direct_calls: &DirectCalls,
    log: &str,
    audit: &str,
) -> Result<Audited, Error> {
    let graph = calls::Graph::new(targets, selected, direct_calls)?;
    check_calls(selected, audit, direct_calls)?;
    let extra = targets
        .iter()
        .filter(|t| graph.needs_domain(&t.name))
        .count();
    let goals: Vec<_> = log
        .lines()
        .filter_map(|l| l.strip_prefix("VERIFICABLE GOALS "))
        .collect();
    let closed: Vec<_> = log
        .lines()
        .filter_map(|l| l.strip_prefix("VERIFICABLE CLOSED "))
        .collect();
    let checks: Vec<_> = audit
        .lines()
        .filter_map(|l| l.strip_prefix("VERIFICABLE CHECKED "))
        .collect();
    let domains: Vec<_> = audit
        .lines()
        .filter_map(|l| l.strip_prefix("VERIFICABLE DOMAIN "))
        .collect();
    let loops = targets
        .iter()
        .filter(|t| t.scalar_loop.is_some())
        .map(|t| t.name.as_str());
    if !audit
        .lines()
        .filter_map(|line| line.strip_prefix("VERIFICABLE LOOP "))
        .eq(loops.map(|name| format!("subject.{name}")))
    {
        return Err(Error::Evidence("missing or unexpected loop records".into()));
    }
    if domains.len() != extra
        || !evidence::complete_records(
            (targets.len() + extra) as u64,
            goals.len() as u64,
            closed.len() as u64,
            (checks.len() + domains.len()) as u64,
        )
    {
        return Err(Error::Evidence(
            "missing or unexpected Lean audit records".into(),
        ));
    }
    crate::correspondence::audited(targets, audit)?;
    let mut proofs = Vec::new();
    let mut discharged = 0u64;
    let mut read = |name: &str, theorem: String, records: &[&str]| -> Result<Theorem, Error> {
        let marker = format!("{name} ");
        let conditions = goals
            .iter()
            .find_map(|line| line.strip_prefix(&marker))
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| Error::Evidence(format!("missing goal count for {name}")))?;
        let closer = if conditions == 0 {
            "hax_mvcgen"
        } else {
            "vrml"
        };
        let record = format!("{name} hax_mvcgen 1 {conditions} {closer}");
        if !closed.contains(&record.as_str()) {
            return Err(Error::Evidence(format!("missing discharge for {name}")));
        }
        // Keep the host's usize bound even when the contract allows a wider sum.
        let additional = conditions as u64;
        if additional > usize::MAX as u64 - discharged {
            return Err(Error::Evidence("invalid goal count".into()));
        }
        discharged = evidence::accumulate_goals(discharged, additional);
        let marker = format!("{theorem} ");
        let axioms = records
            .iter()
            .find_map(|line| line.strip_prefix(&marker))
            .ok_or_else(|| Error::Evidence(format!("missing axiom audit for {theorem}")))?;
        let mut allowed = Vec::new();
        for ax in axioms.split(',').filter(|_| !axioms.is_empty()) {
            if !matches!(ax, "propext" | "Classical.choice" | "Quot.sound")
                || allowed.iter().any(|item| item == ax)
            {
                return Err(Error::Evidence(format!("unapproved axiom in {theorem}")));
            }
            allowed.push(ax.to_owned());
        }
        Ok(Theorem {
            name: theorem,
            conditions,
            axioms: allowed,
        })
    };
    for target in targets {
        let name = &target.name;
        let mut proof = read(name, format!("subject.{name}.spec.proof"), &checks)?;
        if graph.needs_domain(name) {
            let domain = read(
                &format!("{name}.calls"),
                format!("subject.{name}.calls.proof"),
                &domains,
            )?;
            proof.conditions += domain.conditions;
            for ax in domain.axioms {
                if !proof.axioms.contains(&ax) {
                    proof.axioms.push(ax);
                }
            }
        }
        proofs.push(proof);
    }
    let rungs: Vec<_> = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("[vrml.ladder] discharged by "))
        .map(str::to_owned)
        .collect();
    let invalid = rungs.iter().any(|r| !NATIVE_TACTICS.contains(&r.as_str()));
    if !evidence::complete_trace(discharged, rungs.len() as u64, invalid) {
        return Err(Error::Evidence(
            "inconsistent Vermilion ladder trace".into(),
        ));
    }
    Ok(Audited(Report {
        mode,
        theorems: proofs,
        rungs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            name: "by".into(),
            arity: 1,
            borrow_observer: false,
            requires: true,
            precondition: crate::Precondition::Witness(vec![("n".into(), "0".into())]),
            scalar_loop: None,
        }
    }

    const SOURCE_REPLAY: &str = "replaying Correspondence\n";
    const SPEC_REPLAY: &str = "replaying Check\n";
    const HEADER: &str =
        "@[spec]\ntheorem «by».spec.proof (n : Std.U8) : «by».spec n\n  := by sorry\n";

    #[test]
    fn keeps_the_statement_and_qualifies_references_to_lean_keywords() {
        let (proof, audit) = scripts(&[target()], HEADER).unwrap();
        assert!(proof.contains("theorem «by».spec.proof (n : Std.U8) : «by».spec n := by"));
        assert!(proof.contains("unfold _root_.subject.by.spec _root_.subject.by"));
        assert!(proof.contains("unfold _root_.subject.by.post _root_.subject.by.pre"));
        assert!(proof.contains("=> hax_mvcgen"));
        assert!(proof.contains("using \"vrml\""));
        assert!(!proof.contains("sorry"));
        assert!(audit.contains("Verificable.audit `subject.by 1 true"));
        assert!(audit.contains("Verificable.auditSpec `subject.by 1 true"));
        assert!(audit.contains("Verificable.auditCorrespondence `subject.by true false"));
    }

    // hax starts a new line after `theorem` if the name is long, as it is for
    // a method on a type such as ConnectionRateLimiterState.
    #[test]
    fn a_long_name_may_start_on_the_line_after_the_theorem_keyword() {
        let wrapped = HEADER.replace(
            "theorem «by».spec.proof (n",
            "theorem\n  «by».spec.proof\n   (n",
        );
        assert_ne!(wrapped, HEADER);
        assert_eq!(
            scripts(&[target()], &wrapped).unwrap(),
            scripts(&[target()], HEADER).unwrap()
        );
        for input in [
            wrapped.replace("@[spec]\n", ""),
            wrapped.replace("theorem\n", "theorems\n"),
            "@[spec]\ntheorem\n".into(),
        ] {
            assert!(
                matches!(scripts(&[target()], &input), Err(Error::Evidence(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn refuses_vacuous_missing_duplicate_or_unknown_obligations() {
        assert!(scripts(&[], "").is_err());
        for input in [
            String::new(),
            HEADER.repeat(2),
            HEADER.replace("«by»", "elsewhere"),
            HEADER.replace(":= by sorry", ""),
            HEADER.replace("@[spec]", "@[step]"),
            HEADER.replace("by sorry", "by trivial"),
        ] {
            assert!(
                matches!(scripts(&[target()], &input), Err(Error::Evidence(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn normalization_requires_a_complete_named_proof_and_no_fictitious_rung() {
        let goals = "VERIFICABLE GOALS by 0\nVERIFICABLE CLOSED by hax_mvcgen 1 0 hax_mvcgen\n";
        let audit = "VERIFICABLE CHECKED subject.by.spec.proof propext\nVERIFICABLE SPEC subject.by\nVERIFICABLE CORRESPONDENCE subject.by\n";
        let run = |log: &str, audit: &str| checked(Mode::Contracts, &[target()], log, audit);
        let report = run(goals, audit)
            .unwrap()
            .correspondence_replayed(SOURCE_REPLAY, SPEC_REPLAY)
            .unwrap()
            .replayed(Ok("replaying VerificableProof".into()))
            .unwrap();
        for bad in [
            "",
            "replaying Other",
            "replaying Check\nreplaying Check",
            "replaying Correspondence\nreplaying Wrong",
            "replaying Check\nerror",
        ] {
            assert!(
                run(goals, audit)
                    .unwrap()
                    .correspondence_replayed(bad, SPEC_REPLAY)
                    .is_err()
            );
            assert!(
                run(goals, audit)
                    .unwrap()
                    .correspondence_replayed(SOURCE_REPLAY, bad)
                    .is_err()
            );
        }
        assert!(!report.theorems[0].used_vrml());
        assert!(report.rungs.is_empty());
        for bad in [
            "VERIFICABLE GOALS by 0\n".into(),
            goals.replace("1 0", "0 0"),
            goals.replace("1 0", "1 1"),
            goals.replace("0 hax_mvcgen", "0 vrml"),
            goals.replace("CLOSED by", "CLOSED f"),
            goals.repeat(2),
            format!("{goals}[vrml.ladder] discharged by grind\n"),
        ] {
            assert!(run(&bad, audit).is_err(), "{bad}");
        }
        assert!(run(goals, "").is_err());
        assert!(run(goals, &audit.replace("propext", "sorryAx")).is_err());
        assert!(
            run(goals, audit)
                .unwrap()
                .correspondence_replayed(SOURCE_REPLAY, SPEC_REPLAY)
                .unwrap()
                .replayed(Ok(String::new()))
                .is_err()
        );
    }

    #[test]
    fn one_audit_record_for_each_exact_method_call() {
        let scan = crate::scan(include_str!("../cases/account.rs"), None).unwrap();
        let rows: Vec<String> = scan
            .targets
            .iter()
            .map(|t| {
                format!(
                    "VERIFICABLE METHOD subject.{} subject.{}\n",
                    t.extracted,
                    t.method.as_deref().unwrap()
                )
            })
            .collect();
        let audit = rows.concat();
        check_calls(&scan.targets, &audit, &DirectCalls::new()).unwrap();
        for bad in [
            String::new(),
            audit.replace("Account.impl.balance", "Account.balance"),
            audit.replace("Account.set", "Other.set"),
            audit.replace(&rows[1], &rows[0]),
            audit.repeat(2),
        ] {
            assert!(check_calls(&scan.targets, &bad, &DirectCalls::new()).is_err());
        }
    }

    #[test]
    fn direct_call_checks_the_helper_and_argument_positions() {
        let targets = ["pick", "forward"].map(|name| Target {
            name: name.into(),
            arity: 2,
            borrow_observer: false,
            requires: false,
            precondition: crate::Precondition::Absent,
            scalar_loop: None,
        });
        let template = |name: &str| {
            format!(
                "@[spec]\ntheorem {name}.spec.proof (x y : Std.U32) : {name}.spec x y := by sorry\n"
            )
        };
        let obligations = template("pick") + &template("forward");
        let edge = |from: &str, to: &str, order: &[usize]| {
            DirectCalls::from([(
                from.to_owned(),
                vec![crate::CallSite {
                    callee: to.to_owned(),
                    range: 0..1,
                    arguments: vec![0..1; order.len()],
                    forwarding: Some(order.to_vec()),
                }],
            )])
        };
        let plan = edge("forward", "pick", &[1, 0]);
        let (proof, audit) = scripts_for(&targets, &obligations, &[], &plan).unwrap();
        assert!(proof.contains("_root_.subject.forward _root_.subject.pick"));
        assert!(audit.contains("Verificable.auditLeaf `subject.pick"));
        assert!(audit.contains("Verificable.auditDirect `subject.forward `subject.pick 2 #[1,0]"));
        for invalid in [
            edge("missing", "pick", &[1, 0]),
            edge("forward", "forward", &[1, 0]),
            edge("forward", "missing", &[1, 0]),
            edge("forward", "pick", &[2, 0]),
            edge("forward", "pick", &[0]),
            edge("forward", "Other.pick", &[1, 0]),
        ] {
            assert!(scripts_for(&targets, &obligations, &[], &invalid).is_err());
        }
        let record = "VERIFICABLE CALL subject.forward subject.pick 1,0\n";
        check_calls(&[], record, &plan).unwrap();
        assert!(check_calls(&[], record, &DirectCalls::new()).is_err());
        for bad in [
            String::new(),
            record.repeat(2),
            record.replace("forward", "other"),
            record.replace("pick", "wrong"),
            record.replace("1,0", "0,1"),
            record.replace("CALL", "METHOD"),
        ] {
            assert!(check_calls(&[], &bad, &plan).is_err());
        }
    }

    #[test]
    fn accepted_tactic_names_match_the_pinned_lean_ladder() {
        let ladder = include_str!("../lean/Vermilion/Obligations.lean");
        let actual: Vec<_> = ladder
            .lines()
            .filter(|line| line.contains(", rungBudget,") || line.contains(", saturateBudget,"))
            .filter_map(|line| line.trim_start().strip_prefix("(\"")?.split_once('"'))
            .map(|(name, _)| name)
            .collect();
        assert_eq!(actual, NATIVE_TACTICS);
    }

    #[test]
    fn reject_overflow_before_adding_untrusted_goal_counts() {
        let targets = [
            target(),
            Target {
                name: "next".into(),
                ..target()
            },
        ];
        let audit = "VERIFICABLE CHECKED subject.by.spec.proof propext\n\
                     VERIFICABLE CHECKED subject.next.spec.proof propext\nVERIFICABLE SPEC subject.by\nVERIFICABLE CORRESPONDENCE subject.by\nVERIFICABLE SPEC subject.next\nVERIFICABLE CORRESPONDENCE subject.next\n";
        for (first, second, reason) in [
            (usize::MAX, 1, "invalid goal count"),
            (1, usize::MAX, "invalid goal count"),
            (usize::MAX - 1, 1, "inconsistent Vermilion ladder trace"),
        ] {
            let log = format!(
                "VERIFICABLE GOALS by {first}\n\
                 VERIFICABLE CLOSED by hax_mvcgen 1 {first} vrml\n\
                 VERIFICABLE GOALS next {second}\n\
                 VERIFICABLE CLOSED next hax_mvcgen 1 {second} vrml\n"
            );
            assert!(matches!(checked(Mode::Contracts, &targets, &log, audit),
                Err(Error::Evidence(message)) if message == reason));
        }
    }

    #[test]
    fn no_verdict_without_goal_ladder_and_unique_approved_axiom_evidence() {
        let goals = "VERIFICABLE GOALS by 1\nVERIFICABLE CLOSED by hax_mvcgen 1 1 vrml\n[vrml.ladder] discharged by omega\n";
        let audit = "VERIFICABLE CHECKED subject.by.spec.proof propext,Quot.sound\nVERIFICABLE SPEC subject.by\nVERIFICABLE CORRESPONDENCE subject.by\n";
        let report = checked(Mode::Contracts, &[target()], goals, audit)
            .unwrap()
            .correspondence_replayed(SOURCE_REPLAY, SPEC_REPLAY)
            .unwrap()
            .replayed(Ok("replaying VerificableProof\n".into()))
            .unwrap();
        assert_eq!(report.theorems[0].conditions, 1);
        assert_eq!(report.theorems[0].axioms, ["propext", "Quot.sound"]);
        assert_eq!(report.rungs, ["omega"]);
        for bad in [
            String::new(),
            goals.replace(" 1", " 0"),
            goals.replace("vrml.ladder", "noop"),
            goals.replace("by omega", "by smt"),
            goals.replace("by omega", "by grind or omega"),
            goals.repeat(2),
        ] {
            assert!(checked(Mode::Contracts, &[target()], &bad, audit).is_err());
        }
        for bad in [
            String::new(),
            audit.repeat(2),
            audit.replace(".by.", ".elsewhere."),
            audit.replace("propext", "sorryAx"),
            audit.replace("propext", "unapproved"),
            audit.replace("propext", "Quot.sound"),
        ] {
            assert!(checked(Mode::Contracts, &[target()], goals, &bad).is_err());
        }
    }
}

#[cfg(test)]
mod properties;
