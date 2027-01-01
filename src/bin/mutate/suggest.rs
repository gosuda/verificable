//! A suggestion is evidence for one more unit test. It never changes the
//! outcome of the Cargo run that led us to look for it.
mod replay;
mod source;

use super::{Mutation, Options, Sandbox, metadata, report::Row};
use serde::Serialize;
use source::{Basis, Rule};
use std::{collections::BTreeMap, fs, path::PathBuf, time::Duration};
use verificable::{
    Error, Verifier,
    testing::{Edition, Kind, Method, MethodStatus, Status, Tester},
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Decision {
    status: &'static str,
    reason: &'static str,
}

type Check<T> = Result<T, Decision>;

fn unavailable(reason: &'static str) -> Decision {
    Decision {
        status: "unavailable",
        reason,
    }
}

fn incomplete(reason: &'static str) -> Decision {
    Decision {
        status: "incomplete",
        reason,
    }
}

#[derive(Serialize)]
pub(super) struct Suggestion {
    #[serde(flatten)]
    decision: Decision,
    #[serde(flatten)]
    regression: Option<Box<Regression>>,
}

#[derive(Serialize)]
struct Regression {
    test: String,
    code: String,
    input: BTreeMap<String, String>,
    basis: Basis,
    property: String,
    command: String,
    seed: u64,
    original_inputs: u64,
    original_passes: usize,
    mutant_failures: usize,
    limitations: &'static str,
}

impl Suggestion {
    fn held(decision: Decision) -> Self {
        Self {
            decision,
            regression: None,
        }
    }

    pub fn not_run() -> Self {
        Self::held(incomplete("Cargo did not establish a repeatable miss."))
    }

    pub fn print(&self) {
        println!(
            "  suggestion {}. {}",
            self.decision.status, self.decision.reason
        );
        if let Some(r) = &self.regression {
            let b = &r.basis;
            println!(
                "  {} {}:{}:{}  {}",
                b.kind, b.file, b.line, b.column, b.expression
            );
            if let Some(requires) = &b.requires {
                println!("  requires {requires}");
            }
            println!(
                "  input={}  property={}",
                serde_json::json!(r.input),
                r.property
            );
            println!(
                "  PBT seed={} original inputs={}. {}",
                r.seed, r.original_inputs, r.limitations
            );
            println!(
                "  Review before adding to {}. Then rerun with {}",
                b.file, r.command
            );
            println!("{}", r.code);
        }
    }
}

// Restrict the additional Cargo runs to the actual library the user tested.
// Do not silently widen --test or pick one package out of a workspace glob.
struct Library {
    package: String,
    file: PathBuf,
    edition: Edition,
    // One rule per top-level function in an immutable library snapshot.
    passed: BTreeMap<String, u64>,
}

impl Library {
    fn select(sandbox: &Sandbox, opts: &Options) -> Check<Self> {
        if opts.scope.test.is_some() {
            return Err(unavailable(
                "A library unit test is outside the --test filter. Select --lib to request suggestions.",
            ));
        }
        let work = sandbox
            .fresh()
            .map_err(|_| incomplete("Could not create the package discovery copy."))?;
        let meta = metadata(&work, opts.timeout).map_err(|error| {
            if error.code == 124 {
                incomplete("Cargo metadata timed out.")
            } else {
                incomplete("Could not determine the package and library with Cargo metadata.")
            }
        })?;
        let mut selected = meta.packages.iter().filter(|p| {
            if let Some(package) = &opts.scope.package {
                return &p.name == package;
            }
            opts.scope.workspace
                || p.id
                    .as_ref()
                    .is_some_and(|id| meta.workspace_default_members.contains(id))
        });
        let package = selected
            .next()
            .filter(|_| selected.next().is_none())
            .ok_or_else(|| {
                unavailable("Suggestions need one unambiguous package. Select --package NAME.")
            })?;
        let mut libraries = package.targets.iter().filter(|t| t.kind == ["lib"]);
        let lib = libraries
            .next()
            .filter(|t| libraries.next().is_none() && t.test == Some(true))
            .ok_or_else(|| unavailable("Expected one library with unit tests enabled."))?;
        let edition = Edition::named(&lib.edition)
            .filter(|_| lib.edition == package.edition)
            .ok_or_else(|| {
                unavailable("Unsupported or inconsistent package and library editions.")
            })?;
        let ambiguous =
            unavailable("Cargo did not identify a unique library source in the project.");
        let path = lib.src_path.as_ref().ok_or(ambiguous)?;
        if meta
            .packages
            .iter()
            .flat_map(|p| &p.targets)
            .filter(|t| t.src_path.as_ref() == Some(path))
            .count()
            != 1
        {
            return Err(ambiguous);
        }
        let root = work.root().canonicalize().map_err(|_| ambiguous)?;
        let source = path.canonicalize().map_err(|_| ambiguous)?;
        let file = source.strip_prefix(root).map_err(|_| ambiguous)?.to_owned();
        Ok(Self {
            package: package.name.clone(),
            file,
            edition,
            passed: BTreeMap::new(),
        })
    }
}

pub(super) fn add(sandbox: &Sandbox, opts: &Options, mutations: &[Mutation], rows: &mut [Row]) {
    let mut library = None;
    for (m, row) in mutations.iter().zip(rows) {
        row.suggestion = Some(match row.cargo.status {
            "missed" => {
                let result = library
                    .get_or_insert_with(|| Library::select(sandbox, opts))
                    .as_mut()
                    .map_err(|e| *e)
                    .and_then(|lib| propose(sandbox, m, lib, opts.timeout));
                match result {
                    Ok(regression) => Suggestion {
                        decision: Decision {
                            status: "confirmed",
                            reason: "The new test passed twice on the original and the same assertion failed twice on this edit.",
                        },
                        regression: Some(Box::new(regression)),
                    },
                    Err(reason) => Suggestion::held(reason),
                }
            }
            "caught" => Suggestion::held(unavailable("An existing test already caught this edit.")),
            _ => Suggestion::not_run(),
        });
    }
}

fn propose(
    sandbox: &Sandbox,
    m: &Mutation,
    lib: &mut Library,
    timeout: Duration,
) -> Check<Regression> {
    if lib.package != m.package || lib.file != std::path::Path::new(&m.file) {
        return Err(unavailable(
            "Suggestions support only functions in the selected library root.",
        ));
    }
    let original = fs::read_to_string(sandbox.pristine().join(&m.file))
        .map_err(|_| incomplete("Could not read the original library."))?;
    let changed = m
        .apply(&original)
        .map_err(|_| incomplete("The recorded edit no longer matches."))?;
    let function = m
        .function
        .as_deref()
        .ok_or_else(|| unavailable("No enclosing function."))?;
    let rule = source::extract(&original, &m.file, function)?;
    let tester = Tester {
        edition: lib.edition,
        verifier: Verifier {
            timeout,
            reuse_dependencies: false,
            ..Verifier::default()
        },
        ..Tester::default()
    };
    let original_inputs = if let Some(&count) = lib.passed.get(function) {
        count
    } else {
        let Sample::Passed(count) = sample(&tester, &rule, &original)? else {
            return Err(unavailable(
                "The proposed rule also fails on the original. Review the property.",
            ));
        };
        lib.passed.insert(function.to_owned(), count);
        count
    };
    let failure = match sample(&tester, &rule, &changed)? {
        Sample::Violation(failure) => failure,
        Sample::Passed(_) => {
            return Err(unavailable(
                "PBT found no violation of this rule on the edited function. Other inputs or properties might distinguish it.",
            ));
        }
    };
    let input: BTreeMap<_, _> = failure.input.into_iter().collect();
    let test = format!("verificable_{}_{}", function, &m.id[..12]);
    let code = rule.regression(&test, &input)?;
    replay::confirm(sandbox, m, timeout, &test, &code, failure.result.as_deref())?;
    Ok(Regression {
        command: format!(
            "cargo test --package {} --lib -- --exact {test}",
            lib.package
        ),
        test,
        code,
        input,
        property: rule.property,
        basis: rule.basis,
        seed: tester.seed,
        original_inputs,
        original_passes: 2,
        mutant_failures: 2,
        limitations: "One input and one stated rule. Review the rule and its independence from the implementation. This check does not prove correctness.",
    })
}

enum Sample {
    Passed(u64),
    Violation(verificable::testing::Failure),
}

// Ask the existing standalone PBT engine for a witness. Its input and
// result are private until Cargo reproduces the specific assertion.
fn sample(tester: &Tester, rule: &Rule, source: &str) -> Check<Sample> {
    let subject = rule.subject(source)?;
    // The paired samples are internal evidence for one suggestion.
    // Do not reuse them or count them as independent user-requested PBT.
    use verificable::incremental::{self, Mode};
    let mut report = incremental::run(Mode::Refresh, || {
        incremental::bypass();
        tester.sample(&subject, &rule.name)
    })
    .0
    .map_err(pbt_error)?;
    if let Some(error) = report.error {
        return Err(pbt_error(error));
    }
    let partial = incomplete("PBT did not complete the selected property check.");
    let [target] = report.targets.as_mut_slice() else {
        return Err(partial);
    };
    let [method] = target.methods.as_slice() else {
        return Err(partial);
    };
    if target.name != rule.name
        || target.property != "contracts"
        || target.requires != rule.basis.requires.is_some()
        || method.method != Method::Pbt
    {
        return Err(partial);
    }
    match (target.status, method.status, target.failure.take()) {
        (Status::Tested, MethodStatus::Passed, None)
            if method.inputs > 0 && (method.exhaustive || method.inputs >= tester.cases as u64) =>
        {
            Ok(Sample::Passed(method.inputs))
        }
        (Status::Failed, MethodStatus::Failed, Some(failure)) => match failure.kind {
            Kind::EnsuresViolated
                if failure.method == Method::Pbt && failure.reproduced && method.inputs > 0 =>
            {
                Ok(Sample::Violation(failure))
            }
            Kind::FunctionPanicked => Err(incomplete(
                "The function panicked during PBT. There is no confirmed assertion failure.",
            )),
            Kind::EnsuresPanicked | Kind::RequiresPanicked => {
                Err(incomplete("A contract expression panicked during PBT."))
            }
            _ => Err(incomplete(
                "PBT did not reproduce a postcondition violation.",
            )),
        },
        (Status::TimedOut, _, _) => Err(incomplete("PBT timed out.")),
        _ => Err(partial),
    }
}

fn pbt_error(error: Error) -> Decision {
    match error {
        Error::Timeout(_) => incomplete("PBT timed out."),
        Error::Tool {
            stage: "test-build",
            ..
        } => incomplete("The standalone property test did not compile."),
        _ => incomplete("Could not run the standalone property test."),
    }
}
