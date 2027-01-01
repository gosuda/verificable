//! Select self-contained items without resolving a workspace or running tools.
//! Both scan and verification use this same analysis of the same input bytes.
mod calls;
mod context;
mod diagnostics;
mod partition;
#[cfg(test)]
mod semantics;

use crate::{
    Error, Mode, Report, Verifier,
    input::{self, Input},
    testing::Edition,
};
pub use calls::{CallContract, CallGraph, CallSite, scan_with_calls};
use context::{Context, closed};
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
    /// One explicitly requested root and all its required helpers.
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected {
    /// Rust function name, qualified by the owner for an inherent method.
    pub name: String,
    /// Name of the function (possibly a generated wrapper) sent to hax.
    pub extracted: String,
    /// Expected Lean method path under `subject`, when a wrapper is needed.
    pub method: Option<String>,
    /// Original type definitions included with this target, in dependency order.
    pub types: Vec<String>,
    /// Explicit contract or automatic panic-freedom check.
    pub mode: Mode,
    /// True when the check assumes an explicit precondition.
    pub requires: bool,
    /// Static analysis of the precondition over the free function or method wrapper.
    pub precondition: crate::Precondition,
    /// A typed Boolean comparison in the postcondition was rewritten as an
    /// equivalent conditional in the temporary Rust input for hax.
    pub normalized_postcondition: bool,
    /// First source line, starting at one.
    pub line: usize,
    /// Inclusive byte offset.
    pub start: usize,
    /// Exclusive byte offset.
    pub end: usize,
}

/// An item outside the selected proof scope.
#[derive(Debug, Clone, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// Coverage relative to the original file.
    pub scope: Scope,
    /// Syntactically eligible targets. Blockers prevent verification even of these.
    pub targets: Vec<Selected>,
    /// Items outside this selection.
    pub excluded: Vec<Excluded>,
    /// Whether Charon must skip generated Debug formatting implementations.
    pub excludes_debug: bool,
    /// Reasons verification cannot proceed.
    pub blockers: Vec<String>,
}

impl Scan {
    /// Machine-readable target inventory. Use [CallGraph::json] for call sites too.
    pub fn json(&self) -> Value {
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(|t| {
                json!({
                    "name":t.name, "extracted":t.extracted, "mode":t.mode.to_string(),
                    "requires":t.requires, "precondition":t.precondition.json(), "method":t.method, "types":t.types,
                    "normalized_postcondition":t.normalized_postcondition,
                    "line":t.line, "start":t.start, "end":t.end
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
            "targets":targets, "excluded":excluded, "blockers":self.blockers,
            "excludes_debug":self.excludes_debug})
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

    /// Check the names, modes, coverage and conditional targets saved by a
    /// [scoped registration](verify_pinned_scope) without running proof tools.
    /// This checks the scan only. It does not compare contract expressions
    /// or verify that the implementation satisfies them.
    pub fn validate_pinned_scope(
        &self,
        expected: &[(&str, Mode)],
        scope: Scope,
        conditional: &[&str],
    ) -> Result<(), Error> {
        self.validate_pins(expected)?;
        if self.scope != scope && (scope, self.scope) != (Scope::Partial, Scope::File) {
            return Err(Error::Input(format!(
                "registered scope {scope} changed to {}, review and re-register",
                self.scope
            )));
        }
        for t in &self.targets {
            if t.requires && !conditional.contains(&t.name.as_str()) {
                return Err(Error::Input(format!(
                    "{}: new precondition on an unconditional contract, review and re-register",
                    t.name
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
fn free<'a>(
    source: &'a str,
    f: &ItemFn,
    ctx: &Context,
    call: Option<Vec<input::calls::CallSite>>,
) -> Result<Input<'a>, String> {
    let calls = call
        .map(|edge| (f.sig.ident.to_string(), edge))
        .into_iter()
        .collect();
    let input = input::parse_with_calls(source, calls).map_err(|e| e.to_string())?;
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
    ctx.check_patterns(&f.sig, &f.attrs, &f.block)?;
    closed(f, !input.direct_calls.is_empty())?;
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
    graph: CallGraph,
    input: Input<'a>,
}

struct Candidate<'a> {
    kind: &'static str,
    name: String,
    line: usize,
    span: std::ops::Range<usize>,
    explicit_contract: bool,
    method: Option<String>,
    definitions: Vec<(String, String)>,
    input: Result<Input<'a>, String>,
}

fn select<'a>(source: &'a str, function: Option<&str>) -> Result<Selection<'a>, Error> {
    select_group(source, function, None)
}

fn select_group<'a>(
    source: &'a str,
    function: Option<&str>,
    group: Option<HashSet<&str>>,
) -> Result<Selection<'a>, Error> {
    Ok(select_source(source, function, group)?.0)
}

// The scan diagnostic also needs the exact parsed file, before any projection.
fn select_source<'a>(
    source: &'a str,
    function: Option<&str>,
    group: Option<HashSet<&str>>,
) -> Result<(Selection<'a>, syn::File, usize), Error> {
    crate::guard::source(source)?;
    let file = syn::parse_file(source)?;
    let ctx = Context::new(&file);
    let mut items = Vec::new();
    let mut methods = crate::methods::analyze(source, &file).into_iter();
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    for item in &file.items {
        let (mut kind, name) = identity(item);
        let span = item.span();
        let line = span.start().line;
        let range = span.byte_range();
        let span = (range.start + offset)..(range.end + offset);
        if let Item::Impl(block) = item {
            let mut extra = block.items.is_empty();
            let mut explicit_contract = ctx.unsupported_impl_contract(block);
            for associated in &block.items {
                let syn::ImplItem::Fn(f) = associated else {
                    extra = true;
                    explicit_contract |= ctx.associated_contract(associated);
                    continue;
                };
                let method = methods
                    .next()
                    .ok_or_else(|| Error::Input("missing method inventory".into()))?;
                let range = f.span().byte_range();
                if method.range != (range.start + offset..range.end + offset) {
                    return Err(Error::Input("inconsistent method source range".into()));
                }
                items.push(method_item(
                    &file,
                    &ctx,
                    method,
                    f,
                    ctx.associated_contract(associated),
                ));
            }
            if extra || explicit_contract {
                items.push(Candidate {
                    kind,
                    name,
                    line,
                    span,
                    explicit_contract,
                    method: None,
                    definitions: Vec::new(),
                    input: Err("unsupported impl item".into()),
                });
            }
            continue;
        }
        let explicit_contract = ctx.contracted(item);
        let input = match item {
            Item::Fn(f) => {
                let text = source
                    .get(span.clone())
                    .ok_or_else(|| Error::Input("invalid source span".into()))?;
                free(text, f, &ctx, None)
            }
            _ if input::test_module(item) => {
                kind = "test-module";
                Err("test-only module excluded from extraction".into())
            }
            _ => Err("outside the standalone scalar language".into()),
        };
        items.push(Candidate {
            kind,
            name,
            line,
            span,
            explicit_contract,
            definitions: Vec::new(),
            method: None,
            input,
        });
    }
    if methods.next().is_some() {
        return Err(Error::Input("unexpected method inventory".into()));
    }
    let edges = calls::resolve(source, &file, &ctx, &mut items);
    let (scan, input) = if let Some(root) = function {
        let requested = input::calls::reachable(root, &edges);
        assemble(None, items, ctx.blockers, function, Some(requested))
    } else if group.is_some() {
        assemble(None, items, ctx.blockers, None, group)
    } else {
        let original = input::parse_with_calls(source, edges).ok();
        assemble(original, items, ctx.blockers, None, None)
    }?;
    let graph = CallGraph::new(scan, function, input.direct_calls.clone(), &file, offset)?;
    Ok((Selection { graph, input }, file, offset))
}

fn method_item<'a>(
    file: &syn::File,
    ctx: &Context,
    item: crate::methods::Method,
    f: &syn::ImplItemFn,
    explicit_contract: bool,
) -> Candidate<'a> {
    let mut definitions = Vec::new();
    let mut method = None;
    let input = item.projection.and_then(|p| {
        ctx.check_patterns(&f.sig, &f.attrs, &f.block)?;
        if ctx.ambiguous.contains(&p.owner) || ctx.names.contains(&p.target.name) {
            return Err(format!("ambiguous name in {}", item.name));
        }
        if !p.owner.is_ascii()
            || !p.owner.starts_with(|c: char| c.is_ascii_alphabetic())
            || item.name != format!("{}::{}", p.owner, f.sig.ident)
        {
            return Err("expected a simple ASCII owner and method name".into());
        }
        // Aeneas reserves the field projection in this namespace and moves
        // a method with the same name under Type.impl.method.
        let clash = file.items.iter().any(|item| {
            let Item::Struct(s) = item else {
                return false;
            };
            s.ident == p.owner
                && s.fields
                    .iter()
                    .any(|field| field.ident.as_ref() == Some(&f.sig.ident))
        });
        let prefix = if clash { "impl." } else { "" };
        method = Some(format!("{}.{prefix}{}", p.owner, f.sig.ident));
        definitions.extend(p.dependencies);
        definitions.push((p.owner, p.definition));
        Ok(Input {
            source: Cow::Owned(format!("{}\n{}", p.implementation, p.wrapper)),
            mode: p.mode,
            normalized_postcondition: false,
            targets: vec![p.target],
            direct_calls: Default::default(),
        })
    });
    Candidate {
        kind: "method",
        name: item.name,
        line: f.span().start().line,
        span: item.range,
        explicit_contract,
        method,
        definitions,
        input,
    }
}

fn derives_debug(definition: &str, blockers: &mut Vec<String>) -> Result<bool, Error> {
    let item = syn::parse_str::<Item>(definition)?;
    blockers.extend(crate::guard::definition(&item));
    let attrs = match item {
        Item::Struct(s) => s.attrs,
        Item::Enum(e) => e.attrs,
        _ => return Err(Error::Input("unexpected receiver dependency".into())),
    };
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let names = attr.parse_args_with(
            syn::punctuated::Punctuated::<syn::Ident, syn::Token![,]>::parse_terminated,
        )?;
        if names.iter().any(|name| name == "Debug") {
            return Ok(true);
        }
    }
    Ok(false)
}

fn assemble<'a>(
    original: Option<Input<'a>>,
    items: Vec<Candidate<'a>>,
    blockers: Vec<String>,
    function: Option<&str>,
    requested: Option<HashSet<&str>>,
) -> Result<(Scan, Input<'a>), Error> {
    // A blocked enclosing context can shadow primitive types or contract
    // attributes. Do not issue scalar witnesses or bounds claims in that case.
    let resolved_context = blockers.is_empty();
    let mut scan = Scan {
        scope: Scope::File,
        targets: Vec::new(),
        excluded: Vec::new(),
        excludes_debug: false,
        blockers,
    };
    let mut mode = None;
    let mut projection = String::new();
    let mut targets = Vec::new();
    let mut direct_calls = input::DirectCalls::new();
    let mut definitions = std::collections::HashMap::new();
    let mut used = HashSet::new();
    let mut names = HashSet::new();
    for item in items {
        let Candidate {
            kind,
            name,
            line,
            span,
            explicit_contract,
            input,
            definitions: deps,
            method,
        } = item;
        if matches!(kind, "function" | "method") && !names.insert(name.clone()) {
            scan.blockers.push(format!("duplicate target {name}"));
        }
        let reason = match input {
            Ok(input) => {
                let [mut target]: [_; 1] = input
                    .targets
                    .try_into()
                    .map_err(|_| Error::Input(format!("{name}: expected one extraction target")))?;
                if !resolved_context && target.requires {
                    target.precondition = crate::Precondition::Unknown(
                        "cannot resolve the enclosing file context".into(),
                    );
                }
                if let Some(reason) = target.blocker(&name) {
                    scan.blockers.push(reason);
                }
                if mode.get_or_insert(input.mode) != &input.mode {
                    scan.blockers
                        .push(format!("{name}: mixed annotated and unannotated targets"));
                }
                if !used.insert(target.name.clone()) {
                    scan.blockers
                        .push(format!("ambiguous extraction name {}", target.name));
                }
                if requested
                    .as_ref()
                    .is_none_or(|set| set.contains(name.as_str()))
                {
                    scan.blockers.extend(crate::guard::name(&name));
                    direct_calls.extend(input.direct_calls);
                    let types = deps.iter().map(|(id, _)| id.clone()).collect();
                    for (id, definition) in deps {
                        match definitions.get(&id) {
                            None => {
                                scan.excludes_debug |=
                                    derives_debug(&definition, &mut scan.blockers)?;
                                projection.push_str(&definition);
                                projection.push('\n');
                                definitions.insert(id, definition);
                            }
                            Some(previous) if previous != &definition => {
                                scan.blockers
                                    .push(format!("conflicting definitions of {id}"));
                            }
                            _ => {}
                        }
                    }
                    scan.targets.push(Selected {
                        name,
                        extracted: target.name.clone(),
                        method,
                        types,
                        requires: target.requires,
                        precondition: target.precondition.clone(),
                        normalized_postcondition: input.normalized_postcondition,
                        mode: input.mode,
                        line,
                        start: span.start,
                        end: span.end,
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
    scan.excluded
        .retain(|e| !matches!(e.kind, "struct" | "enum") || !definitions.contains_key(&e.name));
    scan.scope = if let Some(requested) = function {
        if !scan.targets.iter().any(|t| t.name == requested) {
            scan.blockers
                .push(format!("no supported target named {requested}"));
        }
        Scope::Function
    } else if scan.excluded.iter().any(|e| e.kind != "test-module") {
        Scope::Partial
    } else {
        Scope::File
    };
    if function.is_none() && targets.is_empty() {
        scan.blockers.push("no supported production targets".into());
    }
    if input::calls::order(targets.iter().map(|t| t.name.as_str()), &direct_calls).len()
        != targets.len()
    {
        scan.blockers
            .push("incomplete or recursive call graph".into());
    }
    let input = match original {
        Some(full)
            if function.is_none()
                && full.targets == targets
                && full.direct_calls == direct_calls =>
        {
            full
        }
        _ => Input {
            mode: mode.unwrap_or(Mode::PanicFreedom),
            normalized_postcondition: scan.targets.iter().any(|t| t.normalized_postcondition),
            source: Cow::Owned(projection),
            targets,
            direct_calls,
        },
    };
    Ok((scan, input))
}

/// Inventory the file without running Cargo, hax or Lean. Inspect `blockers`
/// before treating a target as eligible.
pub fn scan(source: &str, function: Option<&str>) -> Result<Scan, Error> {
    Ok(scan_with_calls(source, function)?.scan)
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
/// dropped contracts and new preconditions on a panic-freedom registration.
/// Name/mode pairs do not record the original scope or `requires` for contracts.
/// Use [`verify_pinned_scope`] to preserve both, as `cargo verificable init` does.
pub fn verify_pinned(
    source: &str,
    function: Option<&str>,
    expected: &[(&str, Mode)],
) -> Result<SelectionReport, Error> {
    Verifier::default().verify_pinned(source, function, expected)
}

/// Verify the name/mode plan plus the scope and assumptions saved by `init`.
/// `conditional` lists the targets that originally had `requires`. An existing
/// precondition can be removed. Its meaning is not compared across versions.
/// A partial registration may grow to cover the file, never the reverse.
pub fn verify_pinned_scope(
    source: &str,
    function: Option<&str>,
    expected: &[(&str, Mode)],
    scope: Scope,
    conditional: &[&str],
) -> Result<SelectionReport, Error> {
    Verifier::default().verify_pinned_scope(source, function, expected, scope, conditional)
}

impl Verifier {
    /// Verify selected items with these run controls.
    pub fn verify_selected(
        &self,
        source: &str,
        function: Option<&str>,
    ) -> Result<SelectionReport, Error> {
        self.verify_selected_in_edition(source, function, Edition::default())
    }

    /// Like [`Self::verify_selected`], using Rust 2021 or 2024 for extraction.
    pub fn verify_selected_in_edition(
        &self,
        source: &str,
        function: Option<&str>,
        edition: Edition,
    ) -> Result<SelectionReport, Error> {
        self.verify_projection(source, source, function, edition)
    }

    /// Mixed test files can omit test-only functions from the selection.
    /// Use the untouched input for all source semantics, including receiver
    /// declarations and contracts outside the span of the function body.
    pub(crate) fn verify_projection(
        &self,
        original: &str,
        projection: &str,
        function: Option<&str>,
        edition: Edition,
    ) -> Result<SelectionReport, Error> {
        self.selection(original, projection, function, edition, Scan::validate)
    }

    /// Verify a registered plan with these run controls.
    pub fn verify_pinned(
        &self,
        source: &str,
        function: Option<&str>,
        expected: &[(&str, Mode)],
    ) -> Result<SelectionReport, Error> {
        self.selection(source, source, function, Edition::default(), |scan| {
            scan.validate_pins(expected)
        })
    }

    /// Check a [scoped registration](verify_pinned_scope) with these run controls.
    pub fn verify_pinned_scope(
        &self,
        source: &str,
        function: Option<&str>,
        expected: &[(&str, Mode)],
        scope: Scope,
        conditional: &[&str],
    ) -> Result<SelectionReport, Error> {
        self.verify_pinned_scope_in_edition(
            source,
            function,
            expected,
            scope,
            conditional,
            Edition::default(),
        )
    }

    /// Like [`Self::verify_pinned_scope`], using Rust 2021 or 2024 for extraction.
    pub fn verify_pinned_scope_in_edition(
        &self,
        source: &str,
        function: Option<&str>,
        expected: &[(&str, Mode)],
        scope: Scope,
        conditional: &[&str],
        edition: Edition,
    ) -> Result<SelectionReport, Error> {
        self.selection(source, source, function, edition, |scan| {
            scan.validate_pinned_scope(expected, scope, conditional)
        })
    }

    fn selection(
        &self,
        original: &str,
        projection: &str,
        function: Option<&str>,
        edition: Edition,
        validate: impl FnOnce(&Scan) -> Result<(), Error>,
    ) -> Result<SelectionReport, Error> {
        crate::inspect::verification(|| {
            let start = Instant::now();
            let Selection { graph, input } = select(projection, function)?;
            validate(&graph)?;
            input.check_loop_names()?;
            crate::incremental::automatic(self.keep.is_none() && self.reuse_dependencies, || {
                let parts = (crate::incremental::active()
                    && self.keep.is_none()
                    && self.reuse_dependencies)
                    .then(|| partition::split(projection, &graph))
                    .flatten();
                let report = if let Some(parts) = parts {
                    partition::verify(self, start, original, &graph, parts, edition)?
                } else {
                    self.run(start, original, &input, Some(&graph), edition)?
                };
                Ok(SelectionReport {
                    report,
                    scan: graph.scan,
                })
            })
        })
    }
}
