//! Inspect the declarations of a fresh, local Lean verification.
//!
//! The ordinary report still determines the proof result and the selection
//! still determines coverage. This is a view of the checked Lean environment
//! for review. It does not check a compiled Rust binary or a later source file.
//!
//! ```no_run
//! let source = "pub fn identity(n: u8) -> u8 { n }";
//! let (result, listing) = verificable::inspect::collect(|| verificable::verify(source));
//! let report = result?;
//! assert_eq!(report.theorems.len(), 1);
//! for declaration in listing.unwrap().declarations {
//!     println!("{} : {}", declaration.name, declaration.ty);
//! }
//! # Ok::<_, verificable::Error>(())
//! ```
mod plan;
#[cfg(test)]
mod tests;

use crate::{Error, process::Runner};
pub(crate) use plan::Plan;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs::{self, File},
    io::Read,
    path::Path,
};

/// All requested declarations from a successful check. A partial selection
/// covers only the targets present in the accompanying verification report.
#[derive(Clone, Debug, Serialize)]
pub struct Inspection {
    /// Match entries to report theorems using their extracted target names.
    pub declarations: Vec<Declaration>,
}

/// One declaration in the environment imported by Lean after kernel replay.
/// The text is for review. Theorems are shown without their proof terms.
#[derive(Clone, Debug, Serialize)]
pub struct Declaration {
    /// Extracted target name, including the generated wrapper for a method.
    pub target: String,
    /// Fully qualified Lean declaration.
    pub name: String,
    /// `theorem` or `definition`.
    pub kind: &'static str,
    /// Position in the verification, such as `source_correct` or `spec_proof`.
    pub role: &'static str,
    /// Type rendered by Lean, serialized under `type`.
    #[serde(rename = "type")]
    pub ty: String,
    /// Lean's rendering of the actual value for a definition only.
    pub value: Option<String>,
    /// Direct constants in the type and, for definitions, the value.
    /// Includes library references, without traversing library internals.
    pub dependencies: Vec<String>,
    /// Transitive axioms from `Lean.collectAxioms` for a theorem. Empty for definitions.
    pub axioms: Vec<String>,
    /// Residual goals after `hax_mvcgen` for `spec_proof` and `calls_proof` only.
    pub goals: Option<usize>,
}

// Match the other bounded Lean transcripts. A partitioned check shares the
// same budget across every component, including the last one to finish.
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Pending,
    Unfinished,
    Complete,
    Repeated,
}

#[derive(Default)]
struct Collection {
    phase: Phase,
    declarations: Vec<Declaration>,
    bytes: usize,
}

thread_local! {
    static CURRENT: RefCell<Option<Collection>> = const { RefCell::new(None) };
}

struct Restore(Option<Collection>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}

// Only the verifier knows that every part of one proof succeeded. The
// closure passed to collect can turn a proof error into Ok(TestReport).
pub(crate) fn verification<T>(check: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    if !requested() {
        return check();
    }
    CURRENT.with_borrow_mut(|scope| {
        let c = scope.as_mut().expect("active inspection scope");
        if c.phase != Phase::Pending {
            c.phase = Phase::Repeated;
            return Err(repeated());
        }
        c.phase = Phase::Unfinished;
        Ok(())
    })?;
    let result = check()?;
    CURRENT.with_borrow_mut(|scope| {
        let c = scope.as_mut().expect("active inspection scope");
        if c.phase == Phase::Unfinished {
            c.phase = Phase::Complete;
        }
    });
    Ok(result)
}

fn repeated() -> Error {
    Error::Evidence("one verification per inspection is required".into())
}

/// Wrap one synchronous verification call on this thread. Nested scopes are
/// isolated. Incremental proof results are bypassed, even inside an explicit
/// [incremental session](crate::incremental::run). Shared dependencies follow
/// the usual verifier setting.
///
/// Returns no listing on error, including a later failure in another proof
/// component, even if the caller embeds it in a successful return value
/// such as `Ok(TestReport)`. A missing or inconsistent declaration or more than 4 MiB of
/// inspection transcripts fails the request. The output can reveal private
/// contracts and code. Only request it for local review.
pub fn collect<T>(
    check: impl FnOnce() -> Result<T, Error>,
) -> (Result<T, Error>, Option<Inspection>) {
    let _restore = Restore(CURRENT.replace(Some(Collection::default())));
    let result = check();
    let collection = CURRENT.take().expect("active inspection scope");
    if result.is_err() || collection.phase == Phase::Unfinished {
        return (result, None);
    }
    if collection.phase == Phase::Repeated {
        return (Err(repeated()), None);
    }
    if collection.phase != Phase::Complete || collection.declarations.is_empty() {
        return (
            Err(Error::Evidence(
                "no replayed declarations to inspect".into(),
            )),
            None,
        );
    }
    // Dependencies are keyed by their fully qualified Lean name, even
    // when declarations were inspected in separate extraction projects.
    let mut names = std::collections::HashSet::new();
    if collection
        .declarations
        .iter()
        .any(|d| !names.insert(&d.name))
    {
        return (
            Err(Error::Evidence("ambiguous inspected declaration".into())),
            None,
        );
    }
    (
        result,
        Some(Inspection {
            declarations: collection.declarations,
        }),
    )
}

pub(crate) fn requested() -> bool {
    CURRENT.with_borrow(Option::is_some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    name: String,
    kind: String,
    #[serde(rename = "type")]
    ty: String,
    value: String,
    dependencies: Vec<String>,
    axioms: Vec<String>,
}

fn oversized() -> Error {
    Error::Evidence("oversized declaration listing".into())
}

impl Plan<'_> {
    pub(crate) fn inspect(
        self,
        runner: &Runner<'_>,
        lean: &Path,
        lock: Option<&File>,
    ) -> Result<(), Error> {
        let budget = CURRENT.with_borrow(|current| {
            MAX_BYTES - current.as_ref().expect("active inspection scope").bytes
        });
        // Send names as data, never as Lean syntax. Only the existing Check
        // module and its imports are queried. No proof module is rebuilt.
        fs::write(lean.join("Inspect.names"), self.names(budget)?)?;
        fs::write(
            lean.join("Inspect.lean"),
            include_str!("../lean/Inspect.lean"),
        )?;
        runner.run_with_lock(
            lean,
            "inspect",
            "lake",
            &["env", "lean", "-DwarningAsError=true", "Inspect.lean"],
            lock,
        )?;
        let log = File::open(runner.dir.join("inspect.log"))?;
        let mut text = String::new();
        log.take(budget as u64 + 1).read_to_string(&mut text)?;
        let declarations = self.decode(&text, budget)?;
        runner.remaining("inspect")?;
        CURRENT.with_borrow_mut(|current| {
            let collection = current.as_mut().expect("active inspection scope");
            collection.bytes += text.len();
            collection.declarations.extend(declarations);
        });
        Ok(())
    }
}
