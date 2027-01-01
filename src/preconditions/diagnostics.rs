//! Explain a known panicking assignment. Never search for a new one here.
use super::{BinOp, FnArg, Interval, Param, Stop, Term, Trial, Ty, arguments, clauses};
use std::{fmt, ops::Range};
use syn::{Attribute, ItemStruct, Signature, spanned::Spanned};

#[derive(serde::Serialize)]
pub(crate) struct Panic {
    operation: &'static str,
    kind: &'static str,
    range: Option<Range<usize>>,
}

impl fmt::Display for Panic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "operation={} kind={} bytes=", self.operation, self.kind)?;
        match &self.range {
            Some(range) => write!(f, "{range:?}"),
            None => f.write_str("unknown"),
        }
    }
}

// Method projections put the receiver's scalar fields in declaration order
// before the arguments, including whole getters that skip enum fields. Use
// the original field names so no generated wrapper offsets reach the report.
fn parameters(sig: &Signature, owner: Option<&ItemStruct>) -> Option<Vec<Param>> {
    let mut inputs = sig.inputs.iter().peekable();
    let mut params = Vec::new();
    if matches!(inputs.peek(), Some(FnArg::Receiver(_))) {
        inputs.next();
        for field in &owner?.fields {
            let Some(id) = crate::input::scalar(&field.ty) else {
                continue;
            };
            params.push(Param {
                name: format!("self.{}", field.ident.as_ref()?),
                ty: if id == "bool" {
                    Ty::Bool
                } else {
                    Ty::unsigned(&id.to_string()).ok()?
                },
            });
        }
    }
    params.extend(arguments(inputs).ok()?);
    Some(params)
}

fn point(param: &Param, input: &(String, String)) -> Option<Interval> {
    let (name, value) = input;
    if !param.name.starts_with("self.") && name != &param.name {
        return None;
    }
    let n = if param.ty == Ty::Bool {
        i128::from(value.parse::<bool>().ok()?)
    } else {
        value.parse().ok()?
    };
    let (lo, hi) = param.ty.bounds();
    (lo..=hi).contains(&n).then_some(Interval::point(n))
}

pub(crate) fn explain(
    attrs: &[Attribute],
    sig: &Signature,
    owner: Option<&ItemStruct>,
    inputs: &[(String, String)],
    source: &str,
    offset: usize,
) -> Option<Panic> {
    let params = parameters(sig, owner)?;
    if params.len() != inputs.len() {
        return None;
    }
    let mut values = Vec::with_capacity(inputs.len());
    for (param, input) in params.iter().zip(inputs) {
        values.push(Some(point(param, input)?));
    }
    // The verdict and satisfiability search are already complete. A single
    // concrete evaluation cannot consume their budget or change their result.
    let mut trial = Trial::new(values);
    // One token in the checked wrapper may stand for three original tokens
    // (`self`, `.`, field). This extra room applies only to the source replay.
    let tokens = if matches!(sig.inputs.first(), Some(FnArg::Receiver(_))) {
        3 * super::MAX_TOKENS
    } else {
        super::MAX_TOKENS
    };
    let clauses = clauses(attrs, tokens).ok()?;
    let [clause] = clauses.as_slice() else {
        return None;
    };
    let mut predicate = Term::parse(clause, &params, 0).ok()?;
    predicate.resolve(Ty::Bool, &mut Vec::new()).ok()?;
    let Err(Stop::Undefined(expr, rhs)) = predicate.eval(&mut trial) else {
        return None;
    };
    if trial.split.is_some() || rhs.0 != rhs.1 {
        return None;
    }
    let (operation, kind, symbol) = match expr.op {
        BinOp::Add(_) => ("add", "overflow", "+"),
        BinOp::Sub(_) => ("sub", "overflow", "-"),
        BinOp::Mul(_) => ("mul", "overflow", "*"),
        BinOp::Div(_) if rhs.0 == 0 => ("div", "division_by_zero", "/"),
        BinOp::Rem(_) if rhs.0 == 0 => ("rem", "remainder_by_zero", "%"),
        BinOp::Div(_) => ("div", "overflow", "/"),
        BinOp::Rem(_) => ("rem", "overflow", "%"),
        _ => return None,
    };
    let span = expr.span().byte_range();
    let op = expr.op.span().byte_range();
    let code = source.get(offset..)?;
    let range = (span.start < op.start
        && op.end < span.end
        && code.get(op) == Some(symbol)
        && code.get(span.clone()).is_some())
    .then_some(span.start + offset..span.end + offset);
    Some(Panic {
        operation,
        kind,
        range,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_source_spans_never_fall_back_to_matching_text() {
        // Synthetic tokens have call-site spans, even if this text contains
        // an otherwise identical operation.
        let function: syn::ItemFn = syn::parse_quote! {
            #[hax_lib::requires(x + 1 > 0)]
            fn increment(x: u8) -> u8 { x }
        };
        let panic = explain(
            &function.attrs,
            &function.sig,
            None,
            &[("x".into(), "255".into())],
            "x + 1",
            0,
        )
        .unwrap();
        assert_eq!(panic.operation, "add");
        assert!(panic.range.is_none());
        assert_eq!(
            panic.to_string(),
            "operation=add kind=overflow bytes=unknown"
        );
    }
}
