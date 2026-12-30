//! The one-based, end-exclusive spans in cargo-mutants 27.1.
use serde::Deserialize;
use std::ops::Range;

#[derive(Clone, Copy, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Copy, Deserialize, Eq, Hash, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Span {
    pub start: Position,
    pub end: Position,
}

impl Span {
    fn valid(self) -> bool {
        self.start.line > 0 && self.start.column > 0 && self.end.column > 0 && self.start < self.end
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Function {
    pub function_name: String,
    pub return_type: String,
    pub span: Span,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Listed {
    pub package: String,
    pub file: String,
    pub function: Option<Function>,
    pub span: Span,
    pub genre: String,
    pub replacement: String,
    pub name: String,
    diff: String,
}

impl Listed {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.file.len() > 4096
            || !self.file.ends_with(".rs")
            || self.file.contains(['\\', ':'])
            || self.file.split('/').any(|c| matches!(c, "" | "." | ".."))
            || self.file.chars().any(char::is_control)
        {
            return Err("expected a relative Rust file in the mutation list".into());
        }
        let invalid = |s: &str| s.len() > 4096 || s.chars().any(char::is_control);
        if self.package.is_empty()
            || self.package.len() > 256
            || !self
                .package
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            || !self.span.valid()
            || self.function.as_ref().is_some_and(|f| {
                !f.span.valid()
                    || f.function_name.is_empty()
                    || invalid(&f.function_name)
                    || invalid(&f.return_type)
            })
            || self.genre.is_empty()
            || invalid(&self.genre)
            || invalid(&self.name)
            || invalid(&self.replacement)
        {
            return Err("invalid or oversized cargo-mutants entry".into());
        }
        Ok(())
    }

    pub(super) fn check_edit(
        &self,
        source: &str,
        range: Range<usize>,
        original: &str,
    ) -> Result<(), &'static str> {
        let replacement = self.replacement.as_str();
        let allowed = match self.genre.as_str() {
            "BinaryOperator" => binary(original, replacement),
            "UnaryOperator" => matches!(original, "-" | "!") && replacement.is_empty(),
            "FnValue" => value(replacement),
            "MatchArmGuard" => matches!(replacement, "true" | "false"),
            "MatchArm" | "StructField" => replacement.is_empty(),
            _ => false,
        };
        if !allowed {
            return Err("unsupported cargo-mutants replacement");
        }
        if original.len() > self.diff.len() {
            return Err("range longer than the cargo-mutants diff");
        }
        if original.contains("//") || original.contains("/*") {
            return Err("replacement could remove a comment");
        }
        let left = &source[..range.start];
        let right = &source[range.end..];
        if (left.ends_with('/') && replacement.starts_with(['/', '*']))
            || ((replacement.ends_with('/') || replacement.is_empty() && left.ends_with('/'))
                && right.starts_with(['/', '*']))
        {
            return Err("edit would introduce a comment");
        }
        if !self.diff_matches(left, original, right) {
            return Err("cargo-mutants diff does not match the source and replacement");
        }
        Ok(())
    }

    fn label_matches(&self, label: &str, original: &str) -> bool {
        let Some(function) = &self.function else {
            return false;
        };
        let name = &function.function_name;
        let replacement = &self.replacement;
        let expected = match self.genre.as_str() {
            "FnValue" => format!("replace {name} {} with {replacement}", function.return_type),
            "BinaryOperator" => format!("replace {original} with {replacement} in {name}"),
            "UnaryOperator" => format!("delete {original} in {name}"),
            "MatchArmGuard" => {
                format!("replace match guard {original} with {replacement} in {name}")
            }
            "MatchArm" => {
                let Some((pattern, _)) = original.split_once("=>") else {
                    return false;
                };
                return label.split_whitespace().collect::<String>()
                    == format!("delete match arm {pattern} in {name}")
                        .split_whitespace()
                        .collect::<String>();
            }
            "StructField" => {
                let Some((field, _)) = original.split_once([':', ',']) else {
                    return false;
                };
                return label.starts_with(&format!("delete field {} from struct ", field.trim()))
                    && label.ends_with(&format!(" expression in {name}"));
            }
            _ => return false,
        };
        label.split_whitespace().eq(expected.split_whitespace())
    }

    // The hunk location, context, removed lines and single insertion must
    // agree. cargo-mutants normalizes CRLF and appends a marker in the diff.
    fn diff_matches(&self, left: &str, original: &str, right: &str) -> bool {
        let start = self.span.start;
        let prefix = format!("{}:{}:{}: ", self.file, start.line, start.column);
        let Some(label) = self.name.strip_prefix(&prefix) else {
            return false;
        };
        let mut lines = self.diff.lines();
        if lines.next().and_then(|s| s.strip_prefix("--- ")) != Some(&self.file)
            || lines.next().and_then(|s| s.strip_prefix("+++ ")) != Some(label)
            || !self.label_matches(label, original)
        {
            return false;
        }
        let Some(header) = lines.next() else {
            return false;
        };
        let mut changes = lines.filter(|s| *s != "\\ No newline at end of file");
        let before = changes.clone().take_while(|s| s.starts_with(' ')).count();
        let after = changes
            .clone()
            .rev()
            .take_while(|s| s.starts_with(' '))
            .count();
        if before >= start.line || before > 8 || after > 8 {
            return false;
        }
        let location = |count| {
            let first = start.line - before;
            if count == 1 {
                first.to_string()
            } else {
                format!("{first},{count}")
            }
        };
        let count = before + 1 + after;
        let old_location = location(count + self.span.end.line - start.line);
        if header != format!("@@ -{old_location} +{} @@", location(count)) {
            return false;
        }
        let mut previous = left.rsplit('\n');
        let mut following = right.split('\n');
        let prefix = previous.next().unwrap_or_default();
        let suffix = following.next().unwrap_or_default().trim_end_matches('\r');
        let context = previous.take(before).collect::<Vec<_>>();
        for prior in context.into_iter().rev() {
            if changes.next().and_then(|s| s.strip_prefix(' '))
                != Some(prior.trim_end_matches('\r'))
            {
                return false;
            }
        }
        if prefix.len() + original.len() + suffix.len() > self.diff.len() {
            return false;
        }
        let old = format!("{prefix}{original}{suffix}");
        let new = format!(
            "+{prefix}{} /* ~ changed by cargo-mutants ~ */{suffix}",
            self.replacement
        );
        old.lines()
            .all(|line| changes.next().and_then(|s| s.strip_prefix('-')) == Some(line))
            && changes.next() == Some(new.as_str())
            && changes.all(|line| {
                line.strip_prefix(' ').is_some_and(|s| {
                    following
                        .next()
                        .is_some_and(|next| next.trim_end_matches('\r') == s)
                })
            })
    }
}

// Accept a closed set of generated constants and wrappers. Never compile an
// arbitrary expression supplied via the listing, even if its diff agrees.
fn value(mut s: &str) -> bool {
    for _ in 0..16 {
        if let Some(inner) = s
            .strip_prefix("Some(")
            .or_else(|| s.strip_prefix("Ok("))
            .and_then(|s| s.strip_suffix(')'))
        {
            s = inner;
        } else if s != "vec![]"
            && let Some(inner) = s.strip_prefix("vec![").and_then(|s| s.strip_suffix(']'))
        {
            s = inner;
        } else {
            break;
        }
    }
    matches!(
        s,
        "0" | "1"
            | "-1"
            | "0.0"
            | "1.0"
            | "-1.0"
            | "true"
            | "false"
            | "None"
            | "vec![]"
            | "()"
            | "Default::default()"
            | "String::new()"
            | "\"xyzzy\".into()"
            | "\"\""
            | "\"xyzzy\""
    )
}

fn binary(old: &str, new: &str) -> bool {
    match old {
        "==" => new == "!=",
        "!=" => new == "==",
        "&&" => new == "||",
        "||" => new == "&&",
        "<" => matches!(new, "==" | ">" | "<="),
        ">" => matches!(new, "==" | "<" | ">="),
        "<=" => new == ">",
        ">=" => new == "<",
        "+" => matches!(new, "-" | "*"),
        "-" | "*" => matches!(new, "+" | "/"),
        "/" => matches!(new, "%" | "*"),
        "%" => matches!(new, "/" | "+"),
        "<<" => new == ">>",
        ">>" => new == "<<",
        "&" => matches!(new, "|" | "^"),
        "|" => matches!(new, "&" | "^"),
        "^" => matches!(new, "|" | "&"),
        "&=" => new == "|=",
        "|=" => new == "&=",
        "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | "^=" => new
            .strip_suffix('=')
            .is_some_and(|op| binary(&old[..old.len() - 1], op)),
        _ => false,
    }
}
