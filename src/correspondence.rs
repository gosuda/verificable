//! Interpret the original Rust, including contracts, in a separate Lean
//! module. The only links to the extraction are the left sides of the
//! theorems, explicit unfolding hints, and the data types checked by state.
//! The temporary crate is never the input to this interpreter.
mod borrow;
mod eval;
pub(crate) mod semantics;
mod state;
mod types;

use crate::{
    Error, Mode, Selected,
    input::{Input, Target},
};
use eval::Eval;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};
use syn::{Expr, FnArg, Item, Type};

/// Names in the symbolic store are Rust places. Their initial values and the
/// final postcondition inputs are projections of positional Lean binders.
struct Model<'a> {
    attrs: &'a [syn::Attribute],
    block: &'a syn::Block,
    inputs: Vec<String>,
    bindings: Vec<(String, String, String)>,
    output: String,
    result: String,
    writes: Vec<String>,
    post_inputs: Vec<String>,
    post_bindings: Vec<(String, String, String)>,
    post_result: String,
    unfold: Vec<String>,
}

fn model<'a>(
    file: &'a syn::File,
    name: &str,
    selection: Option<&Selected>,
) -> Result<Model<'a>, String> {
    if let Some(s) = selection {
        if s.extracted != name {
            return Err("wrong extracted name in selection".into());
        }
        if s.method.is_some() {
            return state::method(file, s);
        }
        if s.name != name {
            return Err("wrong free function in selection".into());
        }
    }
    let mut functions = file.items.iter().filter_map(|item| match item {
        Item::Fn(f) if f.sig.ident == name => Some(f),
        _ => None,
    });
    let (Some(f), None) = (functions.next(), functions.next()) else {
        return Err("missing or ambiguous source function".into());
    };
    if matches!(f.sig.inputs.first(), Some(FnArg::Typed(p)) if matches!(&*p.ty, Type::Reference(_)))
    {
        state::reference(f)
    } else {
        let mut model = state::scalar_function(f)?;
        if let Some(plan) = crate::input::minmax::analyze(f).map_err(|e| e.to_string())? {
            let width = plan.lean_width();
            for method in plan.methods() {
                let hint = format!("_root_.Verificable.MinMax.{width}_{method}_eq");
                if !model.unfold.contains(&hint) {
                    model.unfold.push(hint);
                }
            }
        }
        Ok(model)
    }
}

fn contracts(
    model: &Model<'_>,
    mode: Mode,
    requires: bool,
) -> Result<(Option<String>, String), String> {
    let (mut pre, mut post) = (None, None);
    for attr in model.attrs {
        let path = attr.path();
        if path.is_ident("doc") {
            continue;
        }
        if path.segments.len() != 2 || path.segments[0].ident != "hax_lib" {
            return Err("unknown source attribute".into());
        }
        match path.segments[1].ident.to_string().as_str() {
            "requires" if pre.is_none() => {
                let e = attr.parse_args::<Expr>().map_err(|e| e.to_string())?;
                pre = Some(Eval::predicate(model, &e, None)?);
            }
            "ensures" if post.is_none() => {
                let e = attr
                    .parse_args::<syn::ExprClosure>()
                    .map_err(|e| e.to_string())?;
                if e.inputs.len() != 1 {
                    return Err("expected one result binder".into());
                }
                post = Some(Eval::predicate(model, &e.body, e.inputs.first())?);
            }
            _ => return Err("unexpected source contract".into()),
        }
    }
    if pre.is_some() != requires || post.is_some() != (mode == Mode::Contracts) {
        return Err("source contracts do not match the requested proof".into());
    }
    Ok((pre, post.unwrap_or_else(|| "  RustM.ok true".into())))
}

// Read signatures from Rust at each boundary. In particular correspondence
// never infers the result type of a call from the hax output or its caller.
#[derive(Default)]
pub(crate) struct Signatures(HashMap<String, (Vec<String>, String)>);

impl Signatures {
    pub(crate) fn read(file: &syn::File) -> Self {
        let mut signatures = Self::default();
        for item in &file.items {
            if let Item::Fn(f) = item
                && let Ok(m) = state::scalar_function(f)
            {
                signatures
                    .0
                    .insert(f.sig.ident.to_string(), (m.inputs, m.result));
            }
        }
        signatures
    }

    pub(crate) fn check(&self, f: &syn::ItemFn) -> Result<(), String> {
        Eval::body(&state::scalar_function(f)?, false, Some(self)).map(drop)
    }
}

fn equation(
    script: &mut String,
    name: &str,
    model: &Model<'_>,
    part: &str,
    rhs: &str,
    hints: &[String],
) {
    let mut binders = Vec::new();
    let mut args = Vec::new();
    let mut bind = |prefix: &str, types: &[String]| {
        for (i, ty) in types.iter().enumerate() {
            binders.push(format!("({prefix}{i} : {ty})"));
            args.push(format!("{prefix}{i}"));
        }
    };
    bind("v", &model.inputs);
    if part == "post" {
        bind("p", &model.post_inputs);
    }
    let result = if part == "body" {
        &model.output
    } else {
        "Bool"
    };
    let mut path = format!("subject.{name}");
    if part != "body" {
        write!(path, ".{part}").unwrap();
    }
    let symbol = format!("«{name}».{part}");
    let mut unfold = vec![format!("_root_.{path}"), symbol.clone()];
    unfold.extend_from_slice(hints);
    writeln!(
        script,
        "\ndef {symbol} {} : RustM {result} :=\n{rhs}",
        binders.join(" ")
    )
    .unwrap();
    writeln!(
        script,
        "\ntheorem {symbol}_eq : _root_.{path} = {symbol} := by\n  funext {}",
        args.join(" ")
    )
    .unwrap();
    if part == "post" && !model.writes.is_empty() {
        let components: Vec<_> = (0..=model.writes.len()).map(|i| format!("r{i}")).collect();
        writeln!(script, "  rcases p0 with ⟨{}⟩", components.join(", ")).unwrap();
    }
    writeln!(
        script,
        r#"  relate_source "{path}" [{}]"#,
        unfold.join(", ")
    )
    .unwrap();
}

fn target_script(
    file: &syn::File,
    input: &Input<'_>,
    target: &Target,
    selected: Option<&Selected>,
    signatures: &Signatures,
    script: &mut String,
) -> Result<(), String> {
    let name = &target.name;
    let mut model = model(file, name, selected)?;
    if model.inputs.len() != target.arity || model.inputs.is_empty() {
        return Err("source arity differs from the proof plan".into());
    }
    if let Some(method) = selected.filter(|s| s.method.is_some()) {
        script.push_str(&state::layout(file, method)?);
    }
    let (pre, post) = contracts(&model, input.mode, target.requires)?;
    let calls = input.direct_calls.get(name);
    if let Some(sites) = calls {
        let f = file
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.sig.ident == name => Some(f),
                _ => None,
            })
            .ok_or("missing scalar caller")?;
        if crate::input::calls::sites(f)? != *sites {
            return Err("inconsistent source calls".into());
        }
        let mut seen = HashSet::new();
        for call in sites {
            if seen.insert(&call.callee) {
                model.unfold.push(format!(
                    "_root_.Verificable.Source.«{}».body_eq",
                    call.callee
                ));
            }
        }
    }
    if target.scalar_loop.is_some() {
        model.unfold.push(format!("_root_.subject.{name}_loop"));
        model
            .unfold
            .push(format!("_root_.subject.{name}_loop.body"));
    }
    let body = Eval::body(
        &model,
        target.scalar_loop.is_some(),
        calls.map(|_| signatures),
    )?;
    equation(script, name, &model, "body", &body, &model.unfold);
    if let Some(pre) = pre {
        equation(script, name, &model, "pre", &pre, &[]);
    }
    equation(script, name, &model, "post", &post, &[]);
    if borrow::observe(script, name, &model) != target.borrow_observer {
        return Err("inconsistent post-call borrow observations".into());
    }
    Ok(())
}

pub(crate) fn script(
    original: &str,
    input: &Input<'_>,
    selected: &[Selected],
) -> Result<String, Error> {
    Ok(generate(original, input, selected)?.source)
}

pub(crate) fn generate(
    original: &str,
    input: &Input<'_>,
    selected: &[Selected],
) -> Result<semantics::Generated, Error> {
    let file = syn::parse_file(original)?;
    if input.targets.is_empty() || (!selected.is_empty() && input.targets.len() != selected.len()) {
        return Err(Error::Evidence(
            "inconsistent source correspondence inventory".into(),
        ));
    }
    let mut script = String::from(include_str!("../lean/Source.lean"));
    script.push_str(
        r#"
namespace Verificable.Source
set_option autoImplicit false
set_option maxHeartbeats 4000000
set_option maxRecDepth 4096
set_option linter.unusedVariables false
set_option linter.unusedSimpArgs false
"#,
    );
    let signatures = Signatures::read(&file);
    let index: HashMap<_, _> = input
        .targets
        .iter()
        .enumerate()
        .map(|(i, t)| (t.name.as_str(), i))
        .collect();
    let order = crate::input::calls::order(
        input.targets.iter().map(|t| t.name.as_str()),
        &input.direct_calls,
    );
    if order.len() != input.targets.len() || index.len() != input.targets.len() {
        return Err(Error::Evidence(
            "incomplete or recursive source call graph".into(),
        ));
    }
    for name in order {
        let i = index[name];
        let t = &input.targets[i];
        target_script(&file, input, t, selected.get(i), &signatures, &mut script).map_err(
            |why| {
                Error::Evidence(format!(
                    "unsupported source correspondence for {}: {why}",
                    t.name
                ))
            },
        )?;
    }
    script.push_str("\nend Verificable.Source\n");
    Ok(semantics::append(&file, input, selected, script))
}

pub(crate) fn compiled(targets: &[Target], log: &str) -> Result<(), Error> {
    let mut expected = Vec::new();
    for t in targets {
        let part = |suffix: &str| format!("VERIFICABLE RELATED subject.{}{suffix}", t.name);
        expected.push(part(""));
        expected.push(part(".post"));
        if t.requires {
            expected.push(part(".pre"));
        }
    }
    let mut seen: Vec<_> = log.lines().collect();
    seen.sort_unstable();
    expected.sort_unstable();
    if expected.is_empty() || seen != expected {
        return Err(Error::Evidence(
            "missing or unexpected source correspondence proofs".into(),
        ));
    }
    Ok(())
}

pub(crate) fn audited(targets: &[Target], log: &str) -> Result<(), Error> {
    for kind in ["SPEC", "CORRESPONDENCE", "OBSERVED"] {
        let prefix = format!("VERIFICABLE {kind} ");
        let mut seen: Vec<_> = log.lines().filter(|s| s.starts_with(&prefix)).collect();
        let mut expected: Vec<_> = targets
            .iter()
            .filter(|t| kind != "OBSERVED" || t.borrow_observer)
            .map(|t| format!("{prefix}subject.{}", t.name))
            .collect();
        seen.sort_unstable();
        expected.sort_unstable();
        if targets.is_empty() || seen != expected {
            return Err(Error::Evidence(format!(
                "missing or unexpected {kind} audit records"
            )));
        }
    }
    Ok(())
}
