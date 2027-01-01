//! What the tests found, as values, JSON and text. Neither format ever
//! uses the words of a proof result for a function that was only tested.
use super::{
    CallTestReport, CodeCoverage, Generation,
    analyze::{self, Function},
    harness::choices::MAX_LENGTH,
    types::Param,
};
use crate::{Error, Precondition, Scope};
use serde_json::{Value, json};
use std::fmt;

macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum $name { $($(#[$doc])* $variant,)+ }

        impl $name {
            /// Every value, in the order of the documentation.
            pub const ALL: &[Self] = &[$(Self::$variant,)+];

            /// The stable name used in text and JSON output.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }

            #[allow(dead_code)]
            pub(super) fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

names! {
    /// Why a function is outside the proof language. One can have several.
    Class {
        /// Reaches a loop that the proof cannot handle.
        Loop = "loop",
        /// Reaches unsafe code.
        Unsafe = "unsafe",
        /// Is an `async fn`.
        Async = "async",
        /// Uses something else, such as slices or shifts.
        Other = "other",
    }
}

names! {
    /// The Rust edition used for the source in tests and proof extraction.
    /// Lean proofs support Rust 2021 and 2024.
    #[derive(Default)]
    Edition {
        /// Tests only. Has `async`, but not the prelude and the captures of 2021.
        Rust2018 = "2018",
        /// A temporary value in a condition lives through the `else` branch.
        Rust2021 = "2021",
        /// The default.
        #[default]
        Rust2024 = "2024",
    }
}

impl Class {
    /// Every method that a function of this class must pass, unless it does
    /// not apply. A function in several classes needs all of them.
    pub fn methods(self) -> &'static [Method] {
        match self {
            Self::Loop | Self::Other => &[Method::Pbt],
            Self::Unsafe => &[Method::Pbt, Method::Miri],
            Self::Async => &[Method::Pbt, Method::Schedules, Method::Cancellation],
        }
    }
}

names! {
    /// A way of testing. Every class requires a fixed set of them.
    Method {
        /// Generated inputs checked against the contract.
        Pbt = "pbt",
        /// Inputs and deterministic schedules of a registered scenario.
        Dst = "dst",
        /// The same inputs under Miri, which detects undefined behavior.
        Miri = "miri",
        /// Overlapping calls in varied orders.
        Schedules = "schedules",
        /// Calls dropped at an await point, checked against an invariant.
        Cancellation = "cancellation",
    }
}

names! {
    /// The result of one method.
    MethodStatus {
        /// Ran completely and found no failure.
        Passed = "passed",
        /// Found a failure.
        Failed = "failed",
        /// Could not run, or did not run enough to count.
        Missing = "missing",
        /// Ran out of time.
        TimedOut = "timeout",
        /// Not needed after an earlier method failed.
        Skipped = "skipped",
        /// Cannot find anything in this function. The reason says why.
        NotApplicable = "not_applicable",
    }
}

names! {
    /// The result for one function.
    Status {
        /// Lean checked and replayed a proof.
        Verified = "verified",
        /// Every required method passed. This is not a proof.
        Tested = "tested",
        /// A recorded input fails.
        Failed = "failed",
        /// A required method is missing or too few inputs ran.
        Incomplete = "incomplete",
        /// Lean can check this function, but no proof ran.
        ProofRequired = "proof_required",
        /// The proof ran and left a goal open.
        OpenGoals = "open_goals",
        /// Ran out of time.
        TimedOut = "timeout",
        /// Cannot be proved or tested.
        Unsupported = "unsupported",
    }
}

names! {
    /// What went wrong for a failing input.
    Kind {
        /// The result does not satisfy `ensures`.
        EnsuresViolated = "ensures_violated",
        /// The function panicked, which includes arithmetic overflow.
        FunctionPanicked = "function_panicked",
        /// Evaluating `requires` panicked. The function did not run.
        RequiresPanicked = "requires_panicked",
        /// Evaluating `ensures` panicked after the function returned.
        EnsuresPanicked = "ensures_panicked",
        /// A cancellation invariant or deterministic model property failed.
        InvariantViolated = "invariant_violated",
        /// Evaluating `cancel_invariant` panicked.
        InvariantPanicked = "invariant_panicked",
        /// Calls of the function wait forever.
        Deadlock = "deadlock",
        /// Miri detected undefined behavior.
        UndefinedBehavior = "undefined_behavior",
        /// The process died, for example from a signal.
        Crashed = "crashed",
        /// This input did not finish within ten seconds.
        TimedOut = "timed_out",
        /// A reached helper's `requires` was false. Its body did not run.
        CallRequiresViolated = "call_requires_violated",
        /// Evaluating a reached helper's `requires` panicked.
        CallRequiresPanicked = "call_requires_panicked",
    }
}

/// What one method did.
#[derive(Debug, Clone)]
pub struct MethodRun {
    /// Which method.
    pub method: Method,
    /// Its result.
    pub status: MethodStatus,
    /// Different inputs that satisfied `requires` and ran. For schedules,
    /// only inputs whose calls overlapped. For cancellation, only inputs in
    /// which a call was dropped before it finished.
    pub inputs: u64,
    /// Different inputs that `requires` rejected.
    pub filtered: u64,
    /// Input draws, including duplicate candidates and boundary probes.
    /// Zero for methods that only replay recorded inputs.
    pub attempts: u64,
    /// Repeated draws skipped before evaluating the contract.
    pub duplicates: u64,
    /// Attempts using constraints extracted from `requires`. The remainder
    /// are independent draws or a full enumeration of argument choices.
    pub guided: u64,
    /// Inputs whose `ensures` could not be evaluated, because another call
    /// held a lock that it reads. They are not part of `inputs`.
    pub unchecked: u64,
    /// True when the inputs are all possible arguments of one call. Never
    /// true for schedules and cancellation, which only try some of the orders
    /// and of the waits at which a call can be dropped.
    pub exhaustive: bool,
    /// Different orders in which calls overlapped. Only for async methods.
    pub orders: Option<u64>,
    /// The most waits of one call. Only for cancellation.
    pub waits: Option<u64>,
    /// At how many of these waits a call was dropped at least once.
    pub dropped_waits: Option<u64>,
    /// Why the method did not pass, unless it found a failure.
    pub reason: Option<String>,
}

impl MethodRun {
    pub(super) fn new(method: Method) -> Self {
        Self {
            method,
            status: MethodStatus::Missing,
            inputs: 0,
            filtered: 0,
            attempts: 0,
            duplicates: 0,
            guided: 0,
            unchecked: 0,
            exhaustive: false,
            orders: None,
            waits: None,
            dropped_waits: None,
            reason: None,
        }
    }

    fn json(&self) -> Value {
        json!({
            "name": self.method.as_str(), "status": self.status.as_str(), "inputs": self.inputs,
            "filtered": self.filtered, "unchecked": self.unchecked, "exhaustive": self.exhaustive, "orders": self.orders,
            "attempts": self.attempts, "duplicates": self.duplicates, "guided": self.guided,
            "waits": self.waits, "dropped_waits": self.dropped_waits, "reason": self.reason,
        })
    }
}

/// A failing input. Pass a nonempty `replay` back to run this case again.
#[derive(Debug, Clone)]
pub struct Failure {
    /// What went wrong.
    pub kind: Kind,
    /// The method that found it.
    pub method: Method,
    /// Panic message or process status. Empty when `ensures` was false.
    pub message: String,
    /// Argument names and values, written as Rust literals where possible.
    pub input: Vec<(String, String)>,
    /// The returned value, if the function returned and its type has Debug.
    pub result: Option<String>,
    /// Which call ran at each step, starting at one. Empty for one call.
    pub order: Vec<u64>,
    /// The recorded choices behind this input. Empty if the registered
    /// failure could not fit in a replay command.
    pub replay: String,
    /// True when no simpler variant fails.
    pub shrunk: bool,
    /// Whether replay confirmed the failure kind for this input. On a real
    /// Tokio runtime the order and timing can differ between runs.
    pub reproduced: bool,
}

impl Failure {
    pub(super) fn json(&self) -> Value {
        let input: serde_json::Map<_, _> = self
            .input
            .iter()
            .map(|(n, v)| (n.clone(), json!(v)))
            .collect();
        json!({
            "kind": self.kind.as_str(), "method": self.method.as_str(), "message": self.message,
            "input": input, "result": self.result, "order": self.order, "replay": self.replay, "shrunk": self.shrunk,
            "reproduced": self.reproduced,
        })
    }
}

/// The result for one function in the file.
#[derive(Debug, Clone)]
pub struct TestTarget {
    /// Rust name, qualified by the type for a method.
    pub name: String,
    /// First source line, starting at one.
    pub line: usize,
    /// Inclusive byte offset of the first attribute or keyword.
    pub start: usize,
    /// Exclusive byte offset.
    pub end: usize,
    /// The result.
    pub status: Status,
    /// Empty when the function belongs to the proof language.
    pub classes: Vec<Class>,
    /// `contracts` when an `ensures` or `cancel_invariant` was checked,
    /// otherwise `panic_freedom`. An `ensures` without the result or an
    /// argument does not count.
    pub property: &'static str,
    /// True when `requires` limited the inputs.
    pub requires: bool,
    /// How the test uses `requires` to propose inputs. None without a
    /// precondition or when no property test applies. An enumeration filters
    /// the original domain and a replay filters its recorded arguments,
    /// even when the condition was understood. [`Tester::plan`](super::Tester::plan)
    /// reports the strategy available for sampling.
    pub generation: Option<Generation>,
    /// The longest slice, vector or string that a test tries. None if no
    /// argument has one.
    pub max_length: Option<usize>,
    /// Static analysis of `requires`, only for the proof language.
    pub precondition: Option<Precondition>,
    /// Why the proof commands exclude this function.
    pub outside_proof: Option<String>,
    /// Every method the classes require, in order.
    pub methods: Vec<MethodRun>,
    /// A failing input, kept even when a later step ran out of time.
    pub failure: Option<Failure>,
    /// Why the function was not tested or proved.
    pub reason: Option<String>,
    /// The exact text of the other items in the file that decide what the
    /// contract means, for [`Pin`](super::Pin). Not part of the output.
    pub uses: Vec<String>,
    /// Limits of the result, for example how memory orderings were treated.
    pub notes: Vec<String>,
    /// The scenario's own seed, coverage and trace for a project DST test.
    /// Absent on ordinary Rust source targets.
    pub dst: Option<Value>,
    /// Native generated-input coverage when requested.
    pub code_coverage: Option<Box<CodeCoverage>>,
}

impl TestTarget {
    pub(super) fn dst_seed(&self) -> Option<u64> {
        self.dst.as_ref()?["seed"].as_u64()
    }

    /// The methods that must pass, without those that do not apply.
    pub fn required(&self) -> Vec<Method> {
        self.methods
            .iter()
            .filter(|m| m.status != MethodStatus::NotApplicable)
            .map(|m| m.method)
            .collect()
    }

    /// Required methods that did not run completely.
    pub fn missing(&self) -> Vec<Method> {
        self.methods
            .iter()
            .filter(|m| matches!(m.status, MethodStatus::Missing | MethodStatus::TimedOut))
            .map(|m| m.method)
            .collect()
    }

    fn json(&self) -> Value {
        let missing: Vec<_> = self.missing().into_iter().map(Method::as_str).collect();
        let classes: Vec<_> = self.classes.iter().map(|c| c.as_str()).collect();
        let methods: Vec<_> = self.methods.iter().map(MethodRun::json).collect();
        let mut value = json!({
            "name": self.name, "line": self.line, "start": self.start, "end": self.end, "status": self.status.as_str(),
            "classes": classes, "property": self.property, "requires": self.requires,
            "generation": self.generation.map(Generation::as_str),
            "max_length": self.max_length,
            "precondition": self.precondition.as_ref().map(Precondition::json),
            "outside_proof": self.outside_proof, "methods": methods, "missing": missing,
            "failure": self.failure.as_ref().map(Failure::json), "reason": self.reason,
            "notes": self.notes,
        });
        if let Some(coverage) = &self.code_coverage {
            value["code_coverage"] = coverage.json();
        }
        if let Some(dst) = &self.dst {
            value["dst"] = dst.clone();
            if let Some(failure) = &self.failure {
                let available = !failure.replay.is_empty();
                value["failure"]["replay_available"] = json!(available);
                if !available {
                    value["failure"]["replay"] = Value::Null;
                }
            }
        }
        value
    }
}

impl fmt::Display for TestTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} line={}", self.status, self.name, self.line)?;
        if !self.classes.is_empty() {
            let classes: Vec<_> = self.classes.iter().map(|c| c.as_str()).collect();
            write!(f, " class={}", classes.join(","))?;
        }
        if let Some(dst) = &self.dst {
            let engine = dst["engine"].as_str().unwrap_or_default();
            if super::dst::input_only(engine) {
                write!(
                    f,
                    " runtime={engine} seed={} probes={} schedule_controlled=false",
                    dst["seed"], dst["probes"]
                )?;
            } else if dst["seed"].is_u64() {
                write!(
                    f,
                    " dst={engine} seed={} paths={} samples={} steps={} probes={}",
                    dst["seed"], dst["paths"], dst["samples"], dst["steps"], dst["probes"]
                )?;
                if let (Some(samples), Some(starts)) = (
                    dst["seeded_samples"].as_u64(),
                    dst["seeded_starts"].as_u64(),
                ) {
                    write!(f, " seeded_samples={samples} seeded_starts={starts}")?;
                }
            } else {
                write!(f, " dst={engine}")?;
            }
            if let Some(mode) = dst["replay_mode"].as_str() {
                write!(f, " replay_mode={mode}")?;
            }
            if let Some(outcome) = dst["replay_outcome"].as_str() {
                write!(f, " replay_outcome={outcome}")?;
            }
        } else if self.status != Status::Unsupported {
            write!(f, " property={} requires={}", self.property, self.requires)?;
        }
        if let Some(length) = self.max_length {
            write!(f, " max_length={length}")?;
        }
        if let Some(mode) = self.generation {
            write!(f, " generation={}", mode.as_str())?;
        }
        if let Some(precondition) = &self.precondition {
            write!(f, " {precondition}")?;
        }
        if let Some(reason) = &self.reason {
            write!(f, ": {reason}")?;
        }
        for note in &self.notes {
            write!(f, " note: {}.", note.trim_end_matches('.'))?;
        }
        for run in &self.methods {
            write!(f, "\n  {} {}", run.method, run.status)?;
            if run.status != MethodStatus::NotApplicable {
                write!(
                    f,
                    " inputs={} filtered={} exhaustive={}",
                    run.inputs, run.filtered, run.exhaustive
                )?;
            }
            if run.unchecked > 0 {
                write!(f, " unchecked={}", run.unchecked)?;
            }
            if (self.requires || run.method == Method::Dst) && run.attempts > 0 {
                write!(
                    f,
                    " attempts={} guided={} duplicates={}",
                    run.attempts, run.guided, run.duplicates
                )?;
            }
            if let Some(orders) = run.orders {
                write!(f, " orders={orders}")?;
            }
            if let (Some(waits), Some(dropped)) = (run.waits, run.dropped_waits) {
                write!(f, " dropped_waits={dropped}/{waits}")?;
            }
            match &run.reason {
                Some(reason) => write!(f, ": {reason}")?,
                None if run.status == MethodStatus::Missing => write!(f, ": did not run")?,
                None => {}
            }
        }
        if let Some(coverage) = &self.code_coverage {
            write!(f, "\n  {coverage}")?;
        }
        Ok(())
    }
}

impl Failure {
    fn write_details(&self, f: &mut impl fmt::Write) -> fmt::Result {
        write!(f, "  failure {} method={}", self.kind, self.method)?;
        for (name, value) in &self.input {
            write!(f, "\n    {name} = {value}")?;
        }
        if let Some(result) = &self.result {
            write!(f, "\n    result = {result}")?;
        }
        if !self.order.is_empty() {
            let order: Vec<_> = self.order.iter().map(u64::to_string).collect();
            write!(f, "\n    order of calls: {}", order.join(" "))?;
        }
        if !self.message.is_empty() {
            write!(f, "\n    message: {}", self.message)?;
        }
        Ok(())
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_details(f)?;
        if self.method == Method::Dst
            || self.replay.starts_with("dst1-")
            || self.replay.starts_with("dst2-")
        {
            return Ok(());
        }
        if !self.shrunk {
            write!(f, "\n    a simpler input may fail too")?;
        }
        if !self.reproduced {
            write!(
                f,
                "\n    could not reproduce this failure on the same input in isolation"
            )?;
        }
        Ok(())
    }
}

/// Results for every selected function, including the ones that did not run.
#[derive(Debug)]
pub struct TestReport {
    /// `File` or `Function`. Tests never cover part of a file silently.
    pub scope: Scope,
    /// The seed for inputs. Files with mixed DST seeds retain the project
    /// default. Each scenario reports its actual seed in `dst`.
    pub seed: u64,
    /// The source edition selected for tests and proof extraction.
    pub edition: Edition,
    /// In source order.
    pub targets: Vec<TestTarget>,
    /// A tool failure or timeout that stopped the run. Earlier results stay.
    pub error: Option<Error>,
    /// True only when Lean proved and replayed every target in a whole-file
    /// selection, with no production items excluded from the original file.
    pub file_verified: bool,
    /// Union of measured source positions for the selected functions.
    pub code_coverage: Option<Box<CodeCoverage>>,
}

impl TestReport {
    fn common_seed(&self) -> Option<u64> {
        self.targets
            .iter()
            .filter_map(TestTarget::dst_seed)
            .all(|seed| seed == self.seed)
            .then_some(self.seed)
    }

    /// 0 only when every selected function was proved. See the README for
    /// the other codes.
    pub fn exit_code(&self) -> u8 {
        let any = |status| self.targets.iter().any(|t| t.status == status);
        let all = |status| self.targets.iter().all(|t| t.status == status);
        match &self.error {
            Some(Error::Timeout(_)) => 124,
            Some(Error::Input(_) | Error::Syntax(_)) => 2,
            Some(Error::OpenGoals { .. }) | None => match () {
                () if any(Status::TimedOut) => 124,
                () if all(Status::Unsupported) => 2,
                () if any(Status::Failed) => 7,
                () if any(Status::OpenGoals) => 1,
                () if any(Status::Incomplete)
                    || any(Status::Unsupported)
                    || any(Status::ProofRequired) =>
                {
                    8
                }
                () if any(Status::Tested) => 6,
                () => 0,
            },
            Some(_) => 3,
        }
    }

    /// The overall result, matching [`Self::exit_code`].
    pub fn status(&self) -> &'static str {
        Self::status_for_code(self.exit_code())
    }

    #[doc(hidden)]
    pub fn status_for_code(code: u8) -> &'static str {
        match code {
            0 => "verified",
            1 => "open_goals",
            2 => "input_error",
            6 => "tested",
            7 => "failed",
            8 => "incomplete",
            124 => "timeout",
            _ => "tool_error",
        }
    }

    /// Machine-readable results, as printed by `cargo verificable test --json`.
    /// `error` stays null here. The command adds its own diagnostic.
    pub fn json(&self) -> Value {
        let code = self.exit_code();
        let mut value = json!({
            "status": self.status(), "exit_code": code, "verified": code == 0,
            "file_verified": self.file_verified,
            "version": env!("CARGO_PKG_VERSION"), "scope": self.scope.to_string(),
            "seed": self.seed, "edition": self.edition.as_str(), "error": null,
            "targets": self.targets.iter().map(TestTarget::json).collect::<Vec<_>>(),
        });
        if self.common_seed().is_none() {
            value["seed_scope"] = json!("default");
        }
        if let Some(coverage) = &self.code_coverage {
            value["code_coverage"] = coverage.json();
        }
        value
    }

    /// Readable results. Pass the original file name. Replay commands quote
    /// it for PowerShell on Windows and for a POSIX shell elsewhere.
    pub fn text(&self, file: &str) -> String {
        self.text_with_edition(file, self.edition != Edition::default())
    }

    // A project can mix editions. Make its replay commands self-contained.
    #[doc(hidden)]
    pub fn text_with_edition(&self, file: &str, explicit: bool) -> String {
        self.render(file, explicit, None)
    }

    pub(super) fn render(
        &self,
        file: &str,
        explicit: bool,
        calls: Option<&CallTestReport>,
    ) -> String {
        self.render_with_failures(file, explicit, calls, &[])
    }

    pub(super) fn render_with_failures(
        &self,
        file: &str,
        explicit: bool,
        calls: Option<&CallTestReport>,
        additional: &[Failure],
    ) -> String {
        let mut out = String::new();
        let file = replay_path(file);
        let edition = match explicit {
            true => format!(" --edition {}", self.edition),
            false => String::new(),
        };
        for target in &self.targets {
            out.push_str(&format!("{target}\n"));
            if let Some(calls) = calls {
                calls.write_details(&mut out);
            }
            for failure in target.failure.iter().chain(additional) {
                if target.dst.is_some() {
                    failure.write_details(&mut out).unwrap();
                    out.push('\n');
                    let action = if super::dst::input_only(target.property) {
                        "retry input only"
                    } else {
                        "replay"
                    };
                    if failure.replay.is_empty() {
                        out.push_str(&format!(
                            "    {action} unavailable (recording exceeds the command limit)\n"
                        ));
                    } else {
                        out.push_str(&format!(
                            "    {action}: cargo verificable test --dst-replay {}\n",
                            failure.replay
                        ));
                    }
                    continue;
                }
                let name = if target.name.contains("::<") {
                    format!("'{}'", target.name)
                } else {
                    target.name.clone()
                };
                let pbt = if calls.is_some() {
                    " --pbt --check-calls"
                } else if target.outside_proof.is_none() {
                    " --pbt"
                } else {
                    ""
                };
                out.push_str(&format!(
                    "{failure}\n    replay: cargo verificable test{pbt}{edition} --function {} --replay {} -- {file}\n",
                    name, failure.replay
                ));
            }
        }
        if let Some(coverage) = &self.code_coverage {
            out.push_str(&format!("file {coverage}\n"));
        }
        out.push_str(&format!(
            "seed={} edition={} scope={}: {}\n",
            self.common_seed()
                .map_or_else(|| "per-scenario".into(), |seed| seed.to_string()),
            self.edition,
            self.scope,
            self.summary()
        ));
        out
    }

    fn summary(&self) -> String {
        if let Some(error @ (Error::Timeout(_) | Error::Input(_) | Error::Evidence(_))) =
            &self.error
        {
            return error.to_string();
        }
        let count = |status| self.targets.iter().filter(|t| t.status == status).count();
        match self.exit_code() {
            0 => "every selected function was proved".into(),
            1 => "Lean left a goal open".into(),
            2 => "no selected function can be tested or proved".into(),
            6 => format!(
                "{} proved, {} tested. Tested means that no tried input failed. It is not a proof",
                count(Status::Verified),
                count(Status::Tested)
            ),
            7 => format!("{} with a failing input", count(Status::Failed)),
            8 => format!(
                "{} without every required test, {} unsupported, {} that need a proof",
                count(Status::Incomplete),
                count(Status::Unsupported),
                count(Status::ProofRequired),
            ),
            124 => format!("{} timed out", count(Status::TimedOut)),
            _ => "a tool failed, so the results are incomplete".into(),
        }
    }
}

pub(super) fn replay_path(path: &str) -> String {
    if path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/_-.+:".contains(&b))
    {
        path.into()
    } else if cfg!(windows) {
        format!("'{}'", path.replace('\'', "''"))
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// The part of a target that is known before anything runs.
pub(super) fn target(function: &Function, file: &analyze::File, sample: bool) -> TestTarget {
    let mut target = TestTarget {
        name: function.name.clone(),
        line: function.line,
        start: function.range.start,
        end: function.range.end,
        status: Status::Unsupported,
        classes: Vec::new(),
        property: "panic_freedom",
        requires: false,
        generation: None,
        max_length: None,
        precondition: None,
        outside_proof: function.outside_proof.clone(),
        methods: Vec::new(),
        failure: None,
        reason: None,
        uses: function.uses.clone(),
        notes: Vec::new(),
        dst: None,
        code_coverage: None,
    };
    let contracts = |explicit| {
        if explicit {
            "contracts"
        } else {
            "panic_freedom"
        }
    };
    if !sample
        && let Some(proof) = file
            .scan
            .targets
            .iter()
            .find(|t| t.start == function.range.start)
    {
        target.status = Status::ProofRequired;
        target.property = contracts(proof.mode == crate::Mode::Contracts);
        target.requires = proof.requires;
        target.precondition = Some(proof.precondition.clone());
        target.reason =
            Some("Lean can check this function, so a test does not count. Add --prove".into());
        return target;
    }
    if sample && function.outside_proof.is_none() {
        target.notes.push(
            "Explicit PBT only. A separate Lean proof is still required for verification.".into(),
        );
    }
    let plan = match super::program::check(function) {
        Ok(plan) => plan,
        Err(reason) => {
            target.reason = Some(reason);
            return target;
        }
    };
    target.classes = plan.classes.clone();
    target.requires = plan.contracts.requires.is_some();
    target.generation = plan.generation.as_ref().map(|p| p.generation());
    let grows = |p: &Param| file.types.grows(&p.storage);
    target.max_length = plan.params.iter().any(grows).then_some(MAX_LENGTH);
    target.property =
        contracts(plan.contracts.checks_result(&plan.params) || plan.contracts.invariant.is_some());
    for method in plan.classes.iter().flat_map(|class| class.methods()) {
        if target.methods.iter().all(|run| run.method != *method) {
            target.methods.push(MethodRun::new(*method));
        }
    }
    match target.generation {
        Some(Generation::Filter) => target.notes.push(
            "requires only filters inputs. For a separate test with a custom input generator, use testing::cases::Cases::generate".into(),
        ),
        Some(Generation::Partial) => target.notes.push(
            "only a prefix of requires can guide generation. For a separate test with a custom input generator, use testing::cases::Cases::generate".into(),
        ),
        _ => {}
    }
    target.notes.extend(plan.notes.iter().cloned());
    if let Some(overlap) = &plan.overlap {
        for (method, status, reason) in &overlap.skipped {
            for run in target.methods.iter_mut().filter(|m| m.method == *method) {
                run.status = *status;
                run.reason = Some(reason.clone());
            }
        }
    }
    target.status = Status::Incomplete;
    target
}
