//! Compile only a closed, acyclic plan to Lean. Order each unfolding from
//! the caller down, so even a shared descendant is unfolded just once.
use crate::{
    Error, Selected,
    input::{
        DirectCalls, Target,
        calls::{self, CallSite},
    },
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::Write,
};

pub(super) struct Graph<'a> {
    calls: &'a DirectCalls,
    order: Vec<&'a str>,
    conditional: HashSet<&'a str>,
}

fn names<'a>(sites: impl Iterator<Item = &'a str>) -> String {
    let items: Vec<_> = sites.map(|name| format!("`subject.{name}")).collect();
    format!("#[{}]", items.join(", "))
}

fn sites(calls: &DirectCalls, name: &str) -> String {
    names(
        calls
            .get(name)
            .into_iter()
            .flatten()
            .map(|c| c.callee.as_str()),
    )
}

pub(super) fn forwarding(sites: &[CallSite]) -> Option<(&str, &[usize])> {
    let [site] = sites else { return None };
    Some((&site.callee, site.forwarding.as_deref()?))
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        targets: &'a [Target],
        selected: &[Selected],
        calls: &'a DirectCalls,
    ) -> Result<Self, Error> {
        let index: HashMap<_, _> = targets
            .iter()
            .enumerate()
            .map(|(i, t)| (t.name.as_str(), (i, t)))
            .collect();
        if index.len() != targets.len()
            || (!selected.is_empty()
                && !selected
                    .iter()
                    .map(|s| &s.extracted)
                    .eq(targets.iter().map(|t| &t.name)))
        {
            return Err(Error::Evidence(
                "selection does not match the extracted targets".into(),
            ));
        }
        let order = calls::order(targets.iter().map(|t| t.name.as_str()), calls);
        if order.len() != targets.len() {
            return Err(Error::Evidence(
                "incomplete or recursive proof dependency".into(),
            ));
        }
        let scalar = |name: &str| {
            index
                .get(name)
                .copied()
                .filter(|&(i, t)| {
                    t.scalar_loop.is_none()
                        && name.starts_with(|c: char| c.is_ascii_lowercase())
                        && name
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                        && selected.get(i).is_none_or(|s| {
                            s.method.is_none() && s.name == name && s.requires == t.requires
                        })
                })
                .map(|(_, target)| target)
        };
        for (caller, sites) in calls {
            let Some(target) = scalar(caller).filter(|_| !sites.is_empty()) else {
                return Err(Error::Evidence(format!("unexpected caller {caller}")));
            };
            for site in sites {
                let valid = scalar(&site.callee).is_some_and(|helper| {
                    helper.arity > 0
                        && helper.arity == site.arguments.len()
                        && site.forwarding.as_ref().is_none_or(|args| {
                            sites.len() == 1
                                && args.len() == helper.arity
                                && args.iter().all(|&i| i < target.arity)
                        })
                });
                if !valid {
                    return Err(Error::Evidence(format!(
                        "invalid call from {caller} to {}",
                        site.callee
                    )));
                }
            }
        }
        let conditional = targets
            .iter()
            .filter(|t| t.requires)
            .map(|t| t.name.as_str())
            .collect();
        Ok(Self {
            calls,
            order,
            conditional,
        })
    }

    pub(super) fn needs_domain(&self, name: &str) -> bool {
        self.calls.get(name).is_some_and(|sites| {
            sites
                .iter()
                .any(|site| self.conditional.contains(site.callee.as_str()))
        })
    }

    pub(super) fn unfold(&self, name: &str) -> String {
        if !self.calls.contains_key(name) {
            return String::new();
        }
        let reached = calls::reachable(name, self.calls);
        let mut out = String::new();
        for &callee in self.order.iter().rev() {
            if callee != name && reached.contains(callee) {
                write!(out, " _root_.subject.{callee}").unwrap();
            }
        }
        out
    }

    pub(super) fn obligations(
        &self,
        target: &Target,
        unfold: &str,
        script: &mut super::Script,
        audit: &mut String,
    ) {
        let name = &target.name;
        let Some(edges) = self.calls.get(name) else {
            return;
        };
        if let Some((callee, positions)) = forwarding(edges) {
            let dependencies = if self.calls.contains_key(callee) {
                format!(" {}", sites(self.calls, callee))
            } else {
                String::new()
            };
            writeln!(audit,
                "run_cmd Verificable.auditDirect `subject.{name} `subject.{callee} {} #[{}]{dependencies}",
                target.arity, super::indices(positions)
            ).unwrap();
        } else {
            let sites = sites(self.calls, name);
            let source = format!("Verificable.Source.«{name}»");
            let binders = (0..edges.len() + target.arity)
                .map(|i| format!("v{i}"))
                .collect::<Vec<_>>()
                .join(" ");
            writeln!(
                audit,
                r#"run_cmd Verificable.prepareSites `subject.{name} {sites}
set_option linter.unusedSimpArgs false in
theorem {source}.calls_eq : {source}.extractedCalls = {source}.sourceCalls := by
  funext {binders}
  relate_source "subject.{name}.calls" [{source}.extractedCalls, {source}.sourceCalls]
run_cmd Verificable.auditSites `subject.{name} {sites}"#
            )
            .unwrap();
        }

        let guards: BTreeSet<_> = edges
            .iter()
            .map(|e| e.callee.as_str())
            .filter(|n| self.conditional.contains(n))
            .collect();
        if guards.is_empty() {
            return;
        }
        let guarded = names(guards.iter().copied());
        let mut pre = String::new();
        for callee in guards {
            write!(pre, " _root_.subject.{callee}.pre").unwrap();
        }
        if target.requires {
            write!(pre, " _root_.subject.{name}.pre").unwrap();
        }
        let args = (0..target.arity)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        writeln!(
            script,
            r#"
run_cmd Verificable.prepareDomains `subject.{name} {guarded}
set_option linter.unusedSimpArgs false in"#
        )
        .unwrap();
        script.theorem(
            &format!("{name}.calls"),
            format_args!(
                r#"theorem «{name}».calls.proof : ∀ {args}, _root_.subject.{name}.calls {args} := by
  intro {args}
  unfold _root_.subject.{name}.calls _root_.Verificable.requireCall{unfold}
  unfold _root_.subject.{name}.post{pre}
  simp (config := {{ failIfUnchanged := false }}) only [Aeneas.Std.bind_ok]"#
            ),
        );
        writeln!(
            audit,
            "run_cmd Verificable.auditDomains `subject.{name} {guarded}"
        )
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Error,
        input::{self, Input, calls},
        proof::{checked_with_calls, scripts_for},
    };

    const SOURCE: &str = "
        #[hax_lib::ensures(|r| r == n)]
        fn quote(n: u8) -> u8 { price(n) }
        #[hax_lib::ensures(|r| r == n)]
        fn price(n: u8) -> u8 { if n < 11 { small(n) } else { n } }
        #[hax_lib::requires(n < 11)]
        #[hax_lib::ensures(|r| r == n)]
        fn small(n: u8) -> u8 { n }";

    fn input(source: &str) -> Input<'_> {
        let mut edges = input::DirectCalls::new();
        for item in syn::parse_file(source).unwrap().items {
            let syn::Item::Fn(f) = item else {
                unreachable!()
            };
            let sites = calls::sites(&f).unwrap();
            if !sites.is_empty() {
                edges.insert(f.sig.ident.to_string(), sites);
            }
        }
        input::parse_with_calls(source, edges).unwrap()
    }

    #[test]
    fn root_requires_a_distinct_obligation_for_every_reached_function() {
        let plan = input(SOURCE);
        let obligation = |name: &str| {
            format!("@[spec]\ntheorem {name}.spec.proof (n : Std.U8) : {name}.spec n := by sorry\n")
        };
        let template = obligation("small") + &obligation("price") + &obligation("quote");
        let run = |text: &str| scripts_for(&plan.targets, text, &[], &plan.direct_calls);
        let (script, audit) = run(&template).unwrap();
        assert!(script.contains("_root_.subject.quote _root_.subject.price _root_.subject.small"));
        assert!(script.contains("theorem «price».calls.proof"));
        assert!(audit.contains("auditSites `subject.price #[`subject.small]"));
        assert!(audit.contains("auditDomains `subject.price #[`subject.small]"));
        for name in ["small", "price", "quote"] {
            assert!(run(&template.replace(&obligation(name), "")).is_err());
            assert!(run(&template.replace(&obligation(name), &obligation("other"))).is_err());
        }
        let mut broken = plan.direct_calls.clone();
        broken.get_mut("price").unwrap()[0].callee = "quote".to_owned();
        assert!(scripts_for(&plan.targets, &template, &[], &broken).is_err());
        assert!(scripts_for(&plan.targets[1..], &template, &[], &plan.direct_calls).is_err());
    }

    #[test]
    fn missing_or_mislabelled_records_cannot_hide_behind_a_successful_root() {
        let plan = input(SOURCE);
        let mut log = String::new();
        let mut audit = String::new();
        for name in ["small", "price", "quote"] {
            log += &format!(
                "VERIFICABLE GOALS {name} 0\nVERIFICABLE CLOSED {name} hax_mvcgen 1 0 hax_mvcgen\n"
            );
            audit += &format!(
                "VERIFICABLE CHECKED subject.{name}.spec.proof propext\nVERIFICABLE SPEC subject.{name}\nVERIFICABLE CORRESPONDENCE subject.{name}\n"
            );
        }
        log += "VERIFICABLE GOALS price.calls 1\nVERIFICABLE CLOSED price.calls hax_mvcgen 1 1 vrml\n[vrml.ladder] discharged by grind\n";
        audit += "VERIFICABLE CALL subject.quote subject.price 0\nVERIFICABLE SITE subject.price 0 subject.small\nVERIFICABLE DOMAIN subject.price.calls.proof Quot.sound\n";
        let run = |trace: &str, records: &str| {
            checked_with_calls(
                plan.mode,
                &plan.targets,
                &[],
                &plan.direct_calls,
                trace,
                records,
            )
        };
        let report = run(&log, &audit).unwrap().0;
        assert_eq!(report.theorems.len(), 3);
        assert_eq!(report.theorems[1].conditions, 1);
        assert_eq!(report.theorems[1].axioms, ["propext", "Quot.sound"]);
        for bad in [
            log.replace("GOALS small ", "GOALS quote "),
            log.replace("CLOSED price ", "CLOSED quote "),
            log.replace("CLOSED price.calls ", "CLOSED price "),
            log.replace("GOALS price.calls ", "GOALS small "),
            log.replace("discharged by grind", "failed"),
        ] {
            assert!(matches!(run(&bad, &audit), Err(Error::Evidence(_))));
        }
        for bad in [
            audit.replace("small.spec.proof", "quote.spec.proof"),
            audit.replace("price.spec.proof", "quote.spec.proof"),
            audit.replace(
                "CORRESPONDENCE subject.small",
                "CORRESPONDENCE subject.price",
            ),
            audit.replace("SPEC subject.price", "SPEC subject.quote"),
            audit.replace("DOMAIN ", ""),
            audit.replace("price.calls.proof", "quote.calls.proof"),
            audit.replace("Quot.sound", "sorryAx"),
            audit.replace("price 0 subject.small", "price 1 subject.small"),
            audit.replace("SITE subject.price", "SITE subject.quote"),
            audit.replace(
                "CALL subject.quote subject.price",
                "CALL subject.quote subject.small",
            ),
        ] {
            assert!(matches!(run(&log, &bad), Err(Error::Evidence(_))));
        }
    }

    #[test]
    fn shared_helpers_have_one_proof_but_an_audit_record_for_every_call() {
        let plan = input(include_str!("../../cases/call_expressions.rs"));
        let graph = super::Graph::new(&plan.targets, &[], &plan.direct_calls).unwrap();
        let unfold = graph.unfold("twice");
        assert_eq!(unfold.matches("_root_.subject.cap").count(), 1);
        assert_eq!(unfold.matches("_root_.subject.small").count(), 1);
        let edges =
            input::DirectCalls::from([("twice".to_owned(), plan.direct_calls["twice"].clone())]);
        let audit = "VERIFICABLE SITE subject.twice 0 subject.cap\n\
                     VERIFICABLE SITE subject.twice 1 subject.small\n\
                     VERIFICABLE SITE subject.twice 2 subject.cap\n\
                     VERIFICABLE SITE subject.twice 3 subject.small\n";
        let check = |a: &str| crate::proof::check_calls(&[], a, &edges);
        check(audit).unwrap();
        assert!(check(&audit.replace("2 subject.cap", "0 subject.cap")).is_err());
        assert!(check(&audit.replace("3 subject.small", "3 subject.cap")).is_err());
        assert!(check(&audit.lines().take(3).collect::<Vec<_>>().join("\n")).is_err());
    }
}
