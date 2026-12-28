//! Resolve just one edge from a scalar caller to an already closed leaf.
//! This is a second pass: a newly accepted caller can never become a leaf.
use super::{Candidate, Context, free};
use crate::input::{self, DirectCalls, scalar};
use std::collections::HashMap;
use syn::{FnArg, Ident, Item, Pat, ReturnType, Signature};

fn parameters(sig: &Signature) -> Option<Vec<(&Ident, &Ident)>> {
    let mut params = Vec::new();
    for p in &sig.inputs {
        let FnArg::Typed(p) = p else { return None };
        let Pat::Ident(id) = &*p.pat else { return None };
        if params.iter().any(|(other, _)| *other == &id.ident) {
            return None;
        }
        params.push((&id.ident, scalar(&p.ty)?));
    }
    Some(params)
}

fn arguments(caller: &Signature, call: &syn::ExprCall, helper: &Signature) -> Option<Vec<usize>> {
    let (ReturnType::Type(_, output), ReturnType::Type(_, result)) =
        (&caller.output, &helper.output)
    else {
        return None;
    };
    if scalar(output)? != scalar(result)? || call.args.len() != helper.inputs.len() {
        return None;
    }
    let bindings = parameters(caller)?;
    if bindings.iter().any(|(name, _)| **name == helper.ident) {
        return None;
    }
    let mut indices = Vec::new();
    for (arg, (_, expected)) in call.args.iter().zip(parameters(helper)?) {
        let name = input::simple_name(arg)?;
        let index = bindings
            .iter()
            .position(|&(id, ty)| id == name && ty == expected)?;
        indices.push(index);
    }
    Some(indices)
}

pub(super) fn resolve<'a>(
    source: &'a str,
    file: &syn::File,
    ctx: &Context,
    items: &mut [Candidate<'a>],
) -> DirectCalls {
    let mut edges = DirectCalls::new();
    // A file of free functions has one candidate per item. Refuse external
    // modules, imports, impls, traits and macro/conditional declarations.
    if !ctx.blockers.is_empty()
        || file.items.iter().any(|item| match item {
            Item::Fn(f) => f.attrs.iter().any(|a| {
                let path = a.path();
                !path.is_ident("doc")
                    && !(path.segments.len() == 2
                        && path.segments[0].ident == "hax_lib"
                        && matches!(
                            path.segments[1].ident.to_string().as_str(),
                            "ensures" | "requires"
                        ))
            }),
            _ => !input::test_module(item),
        })
    {
        return edges;
    }
    let leaves: HashMap<_, _> = file
        .items
        .iter()
        .zip(items.iter())
        .filter_map(|(item, candidate)| {
            let Item::Fn(f) = item else { return None };
            let input = candidate.input.as_ref().ok()?;
            let [target] = input.targets.as_slice() else {
                return None;
            };
            (!target.requires && target.scalar_loop.is_none()).then_some((&f.sig.ident, &f.sig))
        })
        .collect();
    for (item, candidate) in file.items.iter().zip(items) {
        let Item::Fn(f) = item else { continue };
        let Some((name, call)) = input::tail_call(&f.block) else {
            continue;
        };
        candidate.input = (|| {
            let helper = leaves.get(name).ok_or_else(|| {
                format!(
                    "{name} must be a unique, closed same-file helper without requires or calls"
                )
            })?;
            let args = arguments(&f.sig, call, helper).ok_or_else(|| {
                format!("{name} needs unshadowed scalar arguments and matching types")
            })?;
            let text = source
                .get(candidate.span.clone())
                .ok_or("invalid caller source span")?;
            let input = free(text, f, ctx, Some((name.to_string(), args)))?;
            edges.extend(input.direct_calls.clone());
            Ok(input)
        })();
    }
    edges
}

#[cfg(test)]
mod tests {
    use crate::selection::select;

    #[test]
    fn records_argument_positions_for_each_edge_and_checks_the_source_again() {
        let src = "fn fit(x:u8,y:u8)->u8{choose(y,x)}
                   fn choose(a:u8,b:u8)->u8{if a == 0 { b } else { a }}
                   fn same(x:u8)->u8{choose(x,x)}";
        let selection = select(src, None).unwrap();
        assert!(selection.scan.blockers.is_empty());
        let edges = selection.input.direct_calls;
        assert_eq!(edges.len(), 2);
        assert_eq!(edges["fit"], ("choose".into(), vec![1, 0]));
        assert_eq!(edges["same"], ("choose".into(), vec![0, 0]));
        assert!(crate::input::parse_with_calls("fn other(x:u8)->u8{x}", edges.clone()).is_err());
        assert!(
            crate::input::parse_with_calls(&src.replace("choose(y,x)", "choose(x,y)"), edges)
                .is_err()
        );
        assert!(
            select(src, Some("choose"))
                .unwrap()
                .input
                .direct_calls
                .is_empty()
        );
    }
}
