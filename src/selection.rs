//! Select self-contained items without resolving a workspace or running tools.
//! Both scan and verification use this same analysis of the same input bytes.
mod context;

use crate::{
    Error, Mode, Report, Verifier,
    input::{self, Input},
};
use context::{Context, closed, contracted};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::HashSet, ops::Deref, time::Instant};
use syn::{Item, ItemFn, spanned::Spanned};

/// Coverage of the requested run. Scope is always relative to one source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// All supported production functions with no other production items skipped.
    File,
    /// Automatic selection in a file containing other production items.
    Partial,
    /// Exactly one explicitly requested function or method.
    Function,
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::File => "file",
            Self::Partial => "partial",
            Self::Function => "function",
        })
    }
}

/// A target identified in the original UTF-8 file. The byte range includes attributes.
#[derive(Debug, Clone)]
pub struct Selected {
    /// Rust function name, qualified by the owner for an inherent method.
    pub name: String,
    /// Name of the function (possibly a generated wrapper) sent to hax.
    pub extracted: String,
    /// Explicit contract or automatic panic-freedom check.
    pub mode: Mode,
    /// True when the check assumes an explicit precondition.
    pub requires: bool,
    /// First source line, starting at one.
    pub line: usize,
    /// Inclusive byte offset.
    pub start: usize,
    /// Exclusive byte offset.
    pub end: usize,
}

/// An item outside the selected proof scope.
#[derive(Debug, Clone)]
pub struct Excluded {
    /// Syntactic kind of item.
    pub kind: &'static str,
    /// Source name when the item has one.
    pub name: String,
    /// First source line.
    pub line: usize,
    /// Why this item is outside the proof.
    pub reason: String,
    /// Whether an explicit contract was detected.
    pub explicit_contract: bool,
}

/// Static inventory. A scan never runs proof tools or establishes a theorem.
#[derive(Debug, Clone)]
pub struct Scan {
    /// Coverage relative to the original file.
    pub scope: Scope,
    /// Syntactically eligible targets. Blockers prevent verification even of these.
    pub targets: Vec<Selected>,
    /// Items outside this selection.
    pub excluded: Vec<Excluded>,
    /// Reasons verification cannot proceed.
    pub blockers: Vec<String>,
}

impl Scan {
    /// Machine-readable inventory equivalent to `cargo verificable scan --json`.
    pub fn json(&self) -> Value {
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(|t| {
                json!({
                    "name":t.name, "extracted":t.extracted, "mode":t.mode.to_string(),
                    "requires":t.requires, "line":t.line, "start":t.start, "end":t.end
                })
            })
            .collect();
        let excluded: Vec<_> = self
            .excluded
            .iter()
            .map(|e| {
                json!({
                    "kind":e.kind, "name":e.name, "line":e.line, "reason":e.reason,
                    "explicit_contract":e.explicit_contract
                })
            })
            .collect();
        json!({"status":"scan", "verified":false, "scope":self.scope.to_string(),
            "targets":targets, "excluded":excluded, "blockers":self.blockers})
    }

    fn validate(&self) -> Result<(), Error> {
        if !self.blockers.is_empty() {
            return Err(Error::Input(self.blockers.join("; ")));
        }
        if self.targets.is_empty() {
            return Err(Error::Input("no selected targets".into()));
        }
        Ok(())
    }

    fn validate_pins(&self, expected: &[(&str, Mode)]) -> Result<(), Error> {
        self.validate()?;
        if expected.len() != self.targets.len() {
            return Err(Error::Input("registered target set has changed".into()));
        }
        let mut seen = HashSet::new();
        for &(name, mode) in expected {
            let target = self
                .targets
                .iter()
                .find(|t| t.name == name)
                .ok_or_else(|| Error::Input(format!("registered target {name} is missing")))?;
            if !seen.insert(name) {
                return Err(Error::Input(format!("duplicate registered target {name}")));
            }
            if mode == Mode::Contracts && target.mode != Mode::Contracts {
                return Err(Error::Input(format!(
                    "{name}: registered contracts removed"
                )));
            }
            if mode == Mode::PanicFreedom && target.requires {
                return Err(Error::Input(format!(
                    "{name}: new precondition restricts panic freedom, review and re-register"
                )));
            }
        }
        Ok(())
    }
}

/// Audited and replayed proofs with their original source coverage.
#[derive(Debug, Clone)]
pub struct SelectionReport {
    /// One proof per selected target, in the same order.
    pub report: Report,
    /// The exact inventory used for extraction.
    pub scan: Scan,
}

impl Deref for SelectionReport {
    type Target = Report;
    fn deref(&self) -> &Report {
        &self.report
    }
}

// The byte range must parse back into exactly the intended item. This also
// protects against changes in how the parser counts BOMs and doc comments.
fn free<'a>(source: &'a str, f: &ItemFn, ctx: &Context) -> Result<Input<'a>, String> {
    let input = input::parse(source).map_err(|e| e.to_string())?;
    let [target] = input.targets.as_slice() else {
        return Err("expected one function".into());
    };
    if f.sig.ident != target.name || target.arity != f.sig.inputs.len() {
        return Err("function range mismatch".into());
    }
    if ctx.names.contains(&target.name) {
        return Err(format!("ambiguous name {}", target.name));
    }
    if let syn::Visibility::Restricted(v) = &f.vis
        && !(v.path.is_ident("crate") || v.path.is_ident("self"))
    {
        return Err("visibility depends on parent modules".into());
    }
    closed(f)?;
    Ok(input)
}

fn identity(item: &Item) -> (&'static str, String) {
    let (kind, id) = match item {
        Item::Fn(f) => ("function", &f.sig.ident),
        Item::Const(c) => ("const", &c.ident),
        Item::Enum(e) => ("enum", &e.ident),
        Item::Mod(m) => ("module", &m.ident),
        Item::Type(t) => ("type", &t.ident),
        Item::Struct(s) => ("struct", &s.ident),
        Item::Static(s) => ("static", &s.ident),
        Item::Union(u) => ("union", &u.ident),
        Item::Trait(t) => ("trait", &t.ident),
        Item::Use(_) => return ("use", String::new()),
        Item::Impl(_) => return ("impl", String::new()),
        Item::Macro(_) => return ("macro", String::new()),
        _ => return ("item", String::new()),
    };
    (kind, id.to_string())
}

struct Selection<'a> {
    scan: Scan,
    input: Input<'a>,
}

fn select<'a>(source: &'a str, function: Option<&str>) -> Result<Selection<'a>, Error> {
    let file = syn::parse_file(source)?;
    let ctx = Context::new(&file);
    let original = input::parse(source).ok();
    let mut scan = Scan {
        scope: if function.is_some() {
            Scope::Function
        } else {
            Scope::File
        },
        targets: Vec::new(),
        excluded: Vec::new(),
        blockers: Vec::new(),
    };
    let mut mode = None;
    let mut projection = String::new();
    let mut targets = Vec::new();
    let offset = source.len() - source.trim_start_matches('\u{feff}').len()
        + file.shebang.as_ref().map_or(0, String::len);
    for item in &file.items {
        let (kind, name) = identity(item);
        let span = item.span();
        let line = span.start().line + usize::from(file.shebang.is_some());
        let range = span.byte_range();
        let start = range.start + offset;
        let end = range.end + offset;
        let explicit_contract = contracted(item);
        let result = match item {
            Item::Fn(f) => {
                let text = source
                    .get(start..end)
                    .ok_or_else(|| Error::Input("invalid source span".into()))?;
                free(text, f, &ctx)
            }
            Item::Mod(_) if original.is_some() => {
                Err("test-only module excluded from extraction".into())
            }
            _ => Err("outside the standalone scalar language".into()),
        };
        let reason = match result {
            Ok(input) => {
                let target = input.targets.into_iter().next().unwrap();
                if mode.get_or_insert(input.mode) != &input.mode {
                    scan.blockers
                        .push(format!("{name}: mixed annotated and unannotated targets"));
                }
                if function.is_none_or(|requested| requested == name) {
                    scan.targets.push(Selected {
                        name,
                        extracted: target.name.clone(),
                        requires: target.requires,
                        mode: input.mode,
                        line,
                        start,
                        end,
                    });
                    targets.push(target);
                    projection.push_str(&input.source);
                    projection.push('\n');
                    continue;
                }
                format!("not requested ({})", input.mode)
            }
            Err(reason) => {
                if explicit_contract {
                    scan.blockers.push(format!(
                        "unsupported explicit contract at line {line}: {reason}"
                    ));
                }
                if function == Some(&name) {
                    scan.blockers.push(format!("{name}: {reason}"));
                }
                if function.is_none() && !(original.is_some() && matches!(item, Item::Mod(_))) {
                    scan.scope = Scope::Partial;
                }
                reason
            }
        };
        scan.excluded.push(Excluded {
            kind,
            name,
            line,
            reason,
            explicit_contract,
        });
    }
    scan.blockers.extend(ctx.blockers);
    if targets.is_empty() {
        scan.blockers.push(match function {
            Some(name) => format!("no supported target named {name}"),
            None => "no supported production targets".into(),
        });
    }
    let input = match original {
        Some(full) if function.is_none() && full.targets == targets => full,
        _ => Input {
            mode: mode.unwrap_or(Mode::PanicFreedom),
            source: Cow::Owned(projection),
            targets,
        },
    };
    Ok(Selection { scan, input })
}

/// Inventory the file without running Cargo, hax or Lean. Inspect `blockers`
/// before treating a target as eligible.
pub fn scan(source: &str, function: Option<&str>) -> Result<Scan, Error> {
    Ok(select(source, function)?.scan)
}

/// Return the exact nonempty name/mode plan to pin in a generated Cargo test.
pub fn plan(source: &str, function: Option<&str>) -> Result<Vec<(String, Mode)>, Error> {
    let scan = scan(source, function)?;
    scan.validate()?;
    Ok(scan.targets.into_iter().map(|t| (t.name, t.mode)).collect())
}

/// Verify an explicit target or all eligible items. Inspect the returned coverage.
pub fn verify_selected(source: &str, function: Option<&str>) -> Result<SelectionReport, Error> {
    Verifier::default().verify_selected(source, function)
}

/// Check registered targets. Reject deleted, renamed or newly unsupported targets,
/// dropped contracts and new preconditions on a previously unconditional check.
pub fn verify_pinned(
    source: &str,
    function: Option<&str>,
    expected: &[(&str, Mode)],
) -> Result<SelectionReport, Error> {
    Verifier::default().verify_pinned(source, function, expected)
}

impl Verifier {
    /// Verify selected items with these run controls.
    pub fn verify_selected(
        &self,
        source: &str,
        function: Option<&str>,
    ) -> Result<SelectionReport, Error> {
        self.selection(source, function, None)
    }

    /// Verify a registered plan with these run controls.
    pub fn verify_pinned(
        &self,
        source: &str,
        function: Option<&str>,
        expected: &[(&str, Mode)],
    ) -> Result<SelectionReport, Error> {
        self.selection(source, function, Some(expected))
    }

    fn selection(
        &self,
        source: &str,
        function: Option<&str>,
        pins: Option<&[(&str, Mode)]>,
    ) -> Result<SelectionReport, Error> {
        let start = Instant::now();
        let Selection { scan, input } = select(source, function)?;
        match pins {
            Some(expected) => scan.validate_pins(expected)?,
            None => scan.validate()?,
        }
        let report = self.run(start, &input, Some(&scan))?;
        Ok(SelectionReport { report, scan })
    }
}
