//! Observe only the original admitted inputs. No callbacks in the subject
//! or in the reduction loop, even if a failing input is replayed many times.
use super::{
    super::{super::score::Guide, choices},
    Source,
};

type Measurement = (Vec<Option<bool>>, Option<i128>);

pub struct Observer {
    pub labels: usize,
    pub target: bool,
    pub measure: fn(&mut Source) -> Measurement,
}

pub(super) struct Feedback {
    observer: Observer,
    guide: Guide,
    inputs: u64,
    hits: Vec<u64>,
    undefined: u64,
    proposals: u64,
    passing: u64,
    scored: u64,
    best: Option<(i128, String)>,
}

impl Feedback {
    pub fn new(observer: Observer) -> Self {
        Self {
            hits: vec![0; observer.labels],
            observer,
            guide: Guide::default(),
            inputs: 0,
            undefined: 0,
            proposals: 0,
            passing: 0,
            scored: 0,
            best: None,
        }
    }

    pub fn propose(&mut self) -> Option<Vec<u64>> {
        let words = self.guide.propose()?;
        self.proposals += 1;
        Some(words)
    }

    pub fn record(&mut self, choices: &[u64], prefix: usize, passed: bool) {
        let mut source = Source::replay(choices.to_vec());
        let (labels, score) = (self.observer.measure)(&mut source);
        assert_eq!(source.choices(), choices);
        assert_eq!(labels.len(), self.hits.len());
        self.inputs += 1;
        if labels.iter().any(Option::is_none) {
            self.undefined += 1;
        }
        for (hits, hit) in self.hits.iter_mut().zip(labels) {
            *hits += u64::from(hit == Some(true));
        }
        if passed && self.observer.target {
            self.passing += 1;
            if let Some(score) = score {
                self.scored += 1;
                self.guide.observe(&choices[prefix..], score, true);
                if self.best.as_ref().is_none_or(|(high, _)| score > *high) {
                    self.best = Some((score, choices::encode(choices)));
                }
            }
        }
    }

    pub fn event(&self) -> String {
        let best = match &self.best {
            Some((score, token)) => format!(r#"["{score}","{token}"]"#),
            None => "null".into(),
        };
        format!(
            r#","measure":{{"inputs":{},"hits":{:?},"undefined":{},"proposals":{},"passing":{},"scored":{},"best":{best}}}"#,
            self.inputs, self.hits, self.undefined, self.proposals, self.passing, self.scored,
        )
    }
}
