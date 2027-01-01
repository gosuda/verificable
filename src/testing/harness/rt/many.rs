//! The generator keeps its deck, probes, and distinct input set alive while
//! the parent checks each new witness in a fresh copy of this executable.
mod feedback;
use super::{Failure, Guide, PANIC, Program, SHRINK_ATTEMPTS, Source, quote};
pub use feedback::Observer;
use std::{
    collections::HashSet,
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(super) fn site(kind: &str) -> Option<String> {
    if kind.ends_with("_panicked") {
        PANIC.with_borrow(|p| p.site.clone())
    } else {
        None
    }
}

pub(super) fn location(site: Option<&str>) -> String {
    site.map_or_else(String::new, |s| format!(r#","site":{}"#, quote(s)))
}

#[derive(Default)]
pub(super) struct Search {
    seen: HashSet<(&'static str, Option<String>)>,
    requires_panics: u64,
    feedback: Option<Box<feedback::Feedback>>,
}

impl Search {
    pub(super) fn new(observer: Option<Observer>) -> Self {
        Self {
            feedback: observer.map(|o| Box::new(feedback::Feedback::new(o))),
            ..Self::default()
        }
    }

    pub(super) fn propose(&mut self) -> Option<Vec<u64>> {
        self.feedback.as_mut()?.propose()
    }

    pub(super) fn record(&mut self, source: &Source, prefix: usize, passed: bool) {
        if let Some(feedback) = &mut self.feedback {
            feedback.record(&source.choices(), prefix, passed);
        }
    }

    pub(super) fn observe(
        &mut self,
        program: &Program,
        source: Source,
        failure: Failure,
        guided: Option<(&Guide, Vec<u64>)>,
    ) -> bool {
        self.requires_panics += u64::from(failure.kind == "requires_panicked");
        let site = site(failure.kind);
        let unknown = failure.kind.ends_with("_panicked") && site.is_none();
        if !self.seen.insert((failure.kind, site)) {
            return false;
        }
        // A resumed unwind may have no hook location. Without a site we
        // cannot tell whether a simpler input reaches the same panic.
        let candidate = if unknown {
            let (_, replay) = program.input(&source.choices());
            failure.report(&replay, false, false, "")
        } else {
            program.simplify(source, failure, SHRINK_ATTEMPTS, guided)
        };
        Self::stop(&candidate)
    }

    pub(super) fn counts(&self) -> String {
        format!(
            r#","observations":{},"requires_panics":{}"#,
            self.seen.len(),
            self.requires_panics
        ) + &self
            .feedback
            .as_ref()
            .map_or_else(String::new, |f| f.event())
    }

    /// Publish atomically. The parent removes the file to resume or renames
    /// it to stop. A later timeout cannot erase an earlier confirmation.
    fn stop(candidate: &str) -> bool {
        let pending = Path::new("../pending");
        fs::write("../writing", candidate).expect("write candidate");
        fs::rename("../writing", pending).expect("publish candidate");
        let start = Instant::now();
        while pending.try_exists().expect("read confirmation") {
            // The parent enforces the shared deadline. Also bound the wait
            // if it goes away during the ten-second per-input check.
            if start.elapsed() > Duration::from_secs(30) {
                panic!("no confirmation from the test runner");
            }
            thread::sleep(Duration::from_millis(5));
        }
        Path::new("../stop")
            .try_exists()
            .expect("read stop decision")
    }
}
