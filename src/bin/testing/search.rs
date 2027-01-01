//! Options specific to one synchronous, directly sampled function.
use verificable::testing::{
    Tester,
    distribution::Requirement,
    multiple::{MAX_FAILURES, MultipleReport, Objectives},
};

#[derive(Default)]
pub(super) struct Search {
    limit: Option<usize>,
    objectives: Objectives,
}

impl Search {
    pub(super) fn option(&mut self, flag: &str, value: &str) -> Option<()> {
        if value.is_empty() || value.starts_with("--") {
            return None;
        }
        match flag {
            "--max-failures" => {
                let limit = value.parse().ok()?;
                if !(1..=MAX_FAILURES).contains(&limit) {
                    return None;
                }
                self.limit = Some(limit);
            }
            "--target" => self.objectives.target = Some(value.into()),
            "--classify" => {
                let (name, text) = value.split_once('=')?;
                self.objectives.labels.push((name.into(), text.into()));
            }
            "--cover" => {
                let (name, limit) = value.split_once(':')?;
                let requirement = match limit.split_once('/') {
                    Some((n, d)) => {
                        Requirement::input(name, 0).fraction(n.parse().ok()?, d.parse().ok()?)
                    }
                    None => Requirement::input(name, limit.parse().ok()?),
                };
                self.objectives.requirements.push(requirement);
            }
            _ => return None,
        }
        Some(())
    }

    pub(super) fn active(&self) -> bool {
        self.limit.is_some()
            || self.objectives.target.is_some()
            || !self.objectives.labels.is_empty()
            || !self.objectives.requirements.is_empty()
    }

    pub(super) fn run(
        &self,
        tester: &Tester,
        source: &str,
        name: &str,
    ) -> Result<MultipleReport, verificable::Error> {
        let limit = self.limit.unwrap_or(1);
        if self.objectives.target.is_none()
            && self.objectives.labels.is_empty()
            && self.objectives.requirements.is_empty()
        {
            tester.sample_many(source, name, limit)
        } else {
            tester.sample_with_objectives(source, name, limit, &self.objectives)
        }
    }
}
