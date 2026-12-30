//! Generalize a byte-slice table only when the test states the round trip.
//! Keep every example length and change just one position at a time.
mod codec;

use super::{Context, Decision, Property, scalar};
use syn::{Expr, Lit, Path, Stmt, Token, punctuated::Punctuated};

fn sample(expr: &Expr) -> Option<Vec<u8>> {
    let mut literal = expr;
    if let Expr::Reference(reference) = expr
        && reference.mutability.is_none()
        && reference.attrs.is_empty()
    {
        literal = &reference.expr;
        if let Expr::Index(index) = literal
            && index.attrs.is_empty()
            && matches!(&*index.index, Expr::Range(r) if r.start.is_none() && r.end.is_none() && r.attrs.is_empty())
        {
            literal = &index.expr;
        }
    }
    match literal {
        Expr::Lit(lit) if lit.attrs.is_empty() => match &lit.lit {
            Lit::ByteStr(s) => {
                // rustc normalizes CRLF in the source before tokenization.
                // Do not strip a carriage return written as an escape.
                let token = s.token().to_string();
                if token.contains("\r\n") {
                    let normalized = token.replace("\r\n", "\n");
                    Some(syn::parse_str::<syn::LitByteStr>(&normalized).ok()?.value())
                } else {
                    Some(s.value())
                }
            }
            _ => None,
        },
        Expr::Array(a) if a.attrs.is_empty() => a
            .elems
            .iter()
            .map(|item| {
                let Expr::Lit(lit) = item else { return None };
                if !lit.attrs.is_empty() {
                    return None;
                }
                match &lit.lit {
                    Lit::Int(n) if matches!(n.suffix(), "" | "u8") => n.base10_parse().ok(),
                    Lit::Byte(b) => Some(b.value()),
                    _ => None,
                }
            })
            .collect(),
        _ => None,
    }
}

fn call(expr: &Expr) -> Option<(&Path, &Expr)> {
    let Expr::Call(c) = expr else { return None };
    let Expr::Path(p) = c.func.as_ref() else {
        return None;
    };
    if !c.attrs.is_empty() || !p.attrs.is_empty() || p.qself.is_some() || c.args.len() != 1 {
        return None;
    }
    Some((&p.path, c.args.first()?))
}

fn input(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none() && p.path.is_ident(name))
}

fn relation<'a>(
    actual: &'a Expr,
    expected: &Expr,
    name: &str,
) -> Option<(&'a Path, &'a Path, &'static str)> {
    let (decoder, encoded) = call(actual)?;
    let Expr::Reference(reference) = encoded else {
        return None;
    };
    if reference.mutability.is_some() || !reference.attrs.is_empty() {
        return None;
    }
    let (encoder, original) = call(&reference.expr)?;
    let (wrapper, expected) = match call(expected) {
        Some((p, e)) if p.is_ident("Ok") => ("Ok", e),
        Some((p, e)) if p.is_ident("Some") => ("Some", e),
        _ => ("", expected),
    };
    let Expr::MethodCall(copy) = expected else {
        return None;
    };
    (copy.attrs.is_empty()
        && copy.method == "to_vec"
        && copy.turbofish.is_none()
        && copy.args.is_empty()
        && input(&copy.receiver, name)
        && input(original, name))
    .then_some((encoder, decoder, wrapper))
}

pub(super) fn round_trip(cx: &Context<'_>, stmts: &[Stmt]) -> Option<Decision> {
    let [Stmt::Expr(Expr::ForLoop(table), _)] = stmts else {
        return None;
    };
    let Expr::Array(samples) = &*table.expr else {
        return None;
    };
    if table.label.is_some() || !table.attrs.is_empty() || !samples.attrs.is_empty() {
        return None;
    }
    let name = scalar::binding(&table.pat)?;
    let mac = match table.body.stmts.as_slice() {
        [Stmt::Macro(m)] if m.attrs.is_empty() => &m.mac,
        [Stmt::Expr(Expr::Macro(m), _)] if m.attrs.is_empty() => &m.mac,
        _ => return None,
    };
    if !mac.path.is_ident("assert_eq") || cx.shadowed_macro(mac.path.get_ident()?) {
        return None;
    }
    let args = mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        .ok()?;
    let mut args = args.iter();
    let (left, right) = (args.next()?, args.next()?);
    if args.next().is_some() {
        return None;
    }
    let (encoder, decoder, wrapper) =
        relation(left, right, &name).or_else(|| relation(right, left, &name))?;
    if !codec::supported(cx, encoder, decoder, wrapper) {
        return Some(Decision::Suggest(
            "check the codec signatures, helper calls and imports or write an explicit byte property",
            "the byte round trip needs local buffer operations and an unambiguous slice to_vec",
        ));
    }
    // The outer sweep supplies all 256 byte values. Bound the inner work
    // to at most 65,536 evaluations and never silently truncate a table.
    let mut positions = 0;
    let mut seeds = Vec::new();
    for expr in &samples.elems {
        let Some(bytes) = sample(expr) else {
            return Some(Decision::Suggest(
                "keep computed examples and put literal byte slices in a separate table",
                "the byte round trip needs literal samples",
            ));
        };
        if bytes.len() > 256 - positions {
            return Some(Decision::Suggest(
                "split the examples into smaller tables or choose an explicit sampling strategy",
                "the byte table exceeds the limit of 256 positions",
            ));
        }
        if !bytes.is_empty() {
            positions += bytes.len();
            seeds.push(format!("&{bytes:?}"));
        }
    }
    if positions == 0 {
        return Some(Decision::Suggest(
            "keep the empty example and add a nonempty sample if the codec accepts one",
            "the byte table has no positions to vary",
        ));
    }
    let seeds = seeds.join(",\n    ");
    let encode = super::text(cx.code(), encoder);
    let decode = super::text(cx.code(), decoder);
    let expected = match wrapper {
        "Ok" => "::std::result::Result::Ok(__verificable_slice.to_vec())",
        "Some" => "::std::option::Option::Some(__verificable_slice.to_vec())",
        _ => "__verificable_slice.to_vec()",
    };
    Some(Decision::Convert(vec![Property {
        types: vec!["u8".into()],
        requires: None,
        check: format!(
            r#"let __verificable_seeds: &[&[::std::primitive::u8]] = &[
    {seeds},
];
for &__verificable_seed in __verificable_seeds {{
    for __verificable_index in 0..__verificable_seed.len() {{
        let mut __verificable_bytes = __verificable_seed.to_vec();
        __verificable_bytes[__verificable_index] = __verificable_input.0;
        let __verificable_slice = __verificable_bytes.as_slice();
        ::std::assert_eq!(
            {decode}(&{encode}(__verificable_slice)),
            {expected},
            "bytes={{:?}} index={{}}", __verificable_slice, __verificable_index,
        );
    }}
}}"#
        ),
        reason: format!(
            "explicit byte round trip through {encode} and {decode}. Vary {positions} byte positions one at a time over 0..=255"
        ),
    }]))
}
