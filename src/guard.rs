//! Bound parser work before constructing a recursive AST. Check Lean names only
//! after selection, when the declarations in the extraction are known.
use crate::Error;
use proc_macro2::{Delimiter, TokenStream, TokenTree};

// Aeneas cfd79c8, src/extract/ExtractBase.ml, Lean branches of builtin_variants
// and builtin_pure_functions. A projection like Reply.ok can capture an
// unqualified RustM.ok. Locals and contract binders don't declare projections.
fn reserved(id: &str) -> bool {
    matches!(
        id.trim_start_matches("r#"),
        "ok" | "fail"
            | "panic"
            | "cont"
            | "done"
            | "return"
            | "fail_"
            | "massert"
            | "read_discriminant"
            | "lift"
            | "get_target"
            | "target_feature_enabled"
    )
}

pub(crate) fn name(path: &str) -> Option<String> {
    let id = path.rsplit("::").next()?;
    reserved(id).then(|| {
        format!(
            "{path} conflicts with reserved Lean extraction name `{id}`. Rename the declaration"
        )
    })
}

pub(crate) fn definition(item: &syn::Item) -> Option<String> {
    fn field(fields: &syn::Fields) -> Option<&syn::Ident> {
        fields
            .iter()
            .filter_map(|f| f.ident.as_ref())
            .find(|id| reserved(&id.to_string()))
    }

    match item {
        syn::Item::Struct(s) => name(&format!("{}::{}", s.ident, field(&s.fields)?)),
        syn::Item::Enum(e) => e
            .variants
            .iter()
            .find_map(|v| name(&format!("{}::{}::{}", e.ident, v.ident, field(&v.fields)?))),
        _ => None,
    }
}

// Limit the lexer's allocation up front. proc_macro2 1.0.113 lexes and drops
// token groups iteratively. It already handles comments, strings and lifetimes.
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_TOKENS: usize = 262_144;

fn tokens(source: &str) -> syn::Result<TokenStream> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    if source.starts_with("#!") && !source.starts_with("#![") {
        // syn::parse_file skips a shebang unless the next token is a bracket
        // group. A comment on the interpreter line must not hide the body.
        if let Ok(stream) = source.parse::<TokenStream>()
            && matches!(stream.clone().into_iter().nth(2),
                Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Bracket)
        {
            return Ok(stream);
        }
        let body = source.split_once('\n').map_or("", |(_, body)| body);
        return Ok(body.parse()?);
    }
    Ok(source.parse()?)
}

// Delimiters aren't the only source of recursion. Prefix operators, call
// chains, paths and even a flat sum can build a deep tree for syn to parse,
// visit or drop. Share one budget along a path, including across groups.
// In debug builds entering a nested type or block costs considerably more
// stack than an operator. Leave headroom on a 2 MiB cargo test stack.
// One path permits at most 25 groups, fewer with surrounding operators.
// These are conservative work units, not a measurement of stack bytes.
const NEST: usize = 12;
const PREFIX: usize = 8;
// Each '<' already costs one unit. A nested generic argument costs NEST in total.
const ANGLE_EXTRA: usize = NEST - 1;
const LIMIT: usize = 25 * NEST;

#[derive(Default)]
struct Expression {
    cost: usize,
    comma_base: usize,
    angle_bases: Vec<usize>,
    angle_peak: usize,
    before_if: Option<(usize, usize, usize)>,
}

impl Expression {
    fn punct(&mut self, ch: char, previous: Previous) {
        match ch {
            ';' => *self = Self::default(),
            ',' => {
                self.cost = self.comma_base;
                self.angle_peak = self.angle_bases.len();
            }
            // A comma inside generic arguments or closure parameters does
            // not end the surrounding expression. Preserve its prefix.
            '<' => {
                // Charge every token and the deepest simultaneous nesting.
                // In f::<T>() + g::<U>(), the two type lists are siblings.
                self.cost += 1;
                self.angle_bases.push(self.comma_base);
                self.angle_peak = self.angle_peak.max(self.angle_bases.len());
                self.comma_base = self.cost;
            }
            // Match arms are independent. A function return arrow, on the
            // other hand, may introduce another nested function pointer.
            '>' if previous == Previous::Punct('=') => *self = Self::default(),
            '>' if previous == Previous::Punct('-') => self.cost += PREFIX,
            '>' => {
                self.cost += 1;
                if let Some(before) = self.angle_bases.pop() {
                    self.comma_base = before;
                }
            }
            '|' => {
                self.cost += 2;
                self.comma_base = self.cost;
            }
            '&' | '*' => self.cost += PREFIX,
            '.' if previous == Previous::Punct('.') => self.cost += 2,
            ':' if previous == Previous::Punct(':') => {}
            '!' | '=' | '-' => self.cost += 2,
            _ => self.cost += 1,
        }
    }

    fn ident(&mut self, id: &str) {
        match id {
            "if" => {
                self.before_if = Some((self.cost, self.comma_base, self.angle_bases.len()));
                self.cost += PREFIX;
            }
            "else" => {
                // syn parses else-if iteratively. Charge the resulting AST
                // node, not the entire preceding condition again.
                if let Some((cost, comma, angles)) = self.before_if.take() {
                    self.angle_bases.truncate(angles);
                    self.angle_peak = self.angle_bases.len();
                    self.cost = cost + 2;
                    self.comma_base = comma;
                }
            }
            "while" | "for" | "match" | "return" | "break" | "yield" | "become" => {
                self.cost += PREFIX
            }
            "as" | "let" => self.cost += 2,
            _ => {}
        }
    }
}

// Distinguish infix operators from nested references and generic arguments.
// An apostrophe and a lifetime do not end a value.
#[derive(Clone, Copy, PartialEq)]
enum Previous {
    Start,
    Value,
    Literal,
    Brace,
    Punct(char),
    Infix(char),
}

pub(crate) fn source(source: &str) -> Result<(), Error> {
    use Previous::*;
    if source.len() > MAX_BYTES {
        return Err(Error::Input(format!("source exceeds {MAX_BYTES} bytes")));
    }
    // Use a worklist, including for inputs that are far beyond the limit.
    // Each token and each pending child is visited once.
    let mut pending = vec![(tokens(source)?, 0)];
    let mut remaining = MAX_TOKENS;
    while let Some((stream, inherited)) = pending.pop() {
        if inherited > LIMIT {
            return Err(too_deep());
        }
        let mut expr = Expression::default();
        let mut prev = Start;
        let mut first = pending.len();
        let mut finish = |pending: &mut [(TokenStream, usize)], cost| {
            // A flat suffix can wrap a parenthesized left operand many times.
            // Charge every sibling once at the end of its expression, so
            // nested groups cannot hide a long chain on either side.
            for (_, child) in &mut pending[first..] {
                *child += inherited + cost + NEST;
            }
            first = pending.len();
        };
        let mut tokens = stream.into_iter().peekable();
        while let Some(token) = tokens.next() {
            if remaining == 0 {
                return Err(Error::Input(format!("source exceeds {MAX_TOKENS} tokens")));
            }
            remaining -= 1;
            // Successive declarations and statements need no semicolon.
            if prev == Brace
                && (matches!(&token, TokenTree::Ident(id) if id != "else" && id != "as")
                    || matches!(&token, TokenTree::Punct(p) if p.as_char() == '#'))
            {
                finish(&mut pending, expr.cost);
                expr = Expression::default();
            }
            let before = expr.cost;
            prev = match token {
                TokenTree::Group(g) => {
                    // Only enclosing angles add depth to this group. In
                    // let x: Vec<T> = f(...), T is outside the call.
                    pending.push((g.stream(), expr.angle_bases.len() * ANGLE_EXTRA));
                    match g.delimiter() {
                        Delimiter::Brace => Brace,
                        // Rustdoc lines become separate #[doc] attributes.
                        Delimiter::Bracket if prev == Punct('#') => Start,
                        _ => {
                            expr.cost += 1; // calls and indexing can chain
                            Value
                        }
                    }
                }
                TokenTree::Punct(p) => {
                    let ch = p.as_char();
                    let less_equal = ch == '<'
                        && p.spacing() == proc_macro2::Spacing::Joint
                        && matches!(tokens.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '=');
                    if ch == '#' || ch == '!' && prev == Punct('#') {
                        Punct('#')
                    } else if (matches!(prev, Value | Literal) && matches!(ch, '&' | '*'))
                        || (prev == Literal && ch == '<')
                        || less_equal
                    {
                        expr.cost += 1;
                        if ch != '*' && p.spacing() == proc_macro2::Spacing::Joint {
                            Infix(ch)
                        } else {
                            Start
                        }
                    } else if prev == Infix(ch) {
                        // The second half of an infix && or integer shift.
                        Start
                    } else {
                        expr.punct(ch, prev);
                        Punct(ch)
                    }
                }
                TokenTree::Ident(id) => {
                    let word = id.to_string();
                    expr.ident(&word);
                    if prev == Punct('\'') || matches!(word.as_str(), "as" | "mut" | "const") {
                        Start
                    } else {
                        Value
                    }
                }
                TokenTree::Literal(_) => Literal,
            };
            if expr.cost < before {
                finish(&mut pending, before);
            }
            if inherited + expr.cost + expr.angle_peak * ANGLE_EXTRA > LIMIT {
                return Err(too_deep());
            }
        }
        finish(&mut pending, expr.cost);
    }
    Ok(())
}

fn too_deep() -> Error {
    Error::Input("Rust nesting or expression complexity exceeds the parser limit".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_work_is_bounded_even_without_nesting() {
        let big = " ".repeat(MAX_BYTES + 1);
        assert!(matches!(source(&big), Err(Error::Input(e)) if e.contains("bytes")));
        let wide = ";".repeat(MAX_TOKENS + 1);
        assert!(matches!(source(&wide), Err(Error::Input(e)) if e.contains("tokens")));
    }
}
