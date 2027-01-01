//! Guard direct source references. Tokenize only candidate files, so comments
//! and strings containing Rust snippets don't become dependencies themselves.
use super::Snapshot;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::path::Path;
use syn::ext::IdentExt;

// Keep ordinary uses of std::path and local variables named path cheap.
// Whitespace or a comment can separate the identifier and punctuation.
fn candidate(text: &str) -> bool {
    text.contains("env")
        || text.contains("var")
        || text.match_indices("include").any(|(i, word)| {
            let tail = &text[i + word.len()..];
            ["", "_str", "_bytes"].iter().any(|suffix| {
                tail.strip_prefix(suffix)
                    .is_some_and(|s| s.trim_start().starts_with(['!', '/']))
            })
        })
        || text.match_indices("path").any(|(i, word)| {
            let before = text[..i].trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
            before.ends_with(['[', ',', '/', '#', '\n'])
                && text[i + word.len()..].trim_start().starts_with(['=', '/'])
        })
}

fn punct(ch: char) -> impl Fn(&TokenTree) -> bool {
    move |t| matches!(t, TokenTree::Punct(p) if p.as_char() == ch)
}

impl Snapshot {
    fn runtime_environment(
        &mut self,
        args: TokenStream,
        root: &Path,
        dir: &Path,
        template: bool,
    ) -> Option<()> {
        let mut args = args.into_iter().skip_while(punct('&'));
        let Some(first) = args.next() else {
            return Some(());
        };
        // A group can hide a literal. Leave dynamic names such as
        // var_os(key) to the caller's cache epoch as before.
        if matches!(first, TokenTree::Group(_)) {
            return None;
        }
        let Ok(name) = syn::parse2::<syn::LitStr>(first.into()) else {
            return Some(());
        };
        // A literal may have a trailing comma. An expression starting
        // with a literal can name a different key.
        match args.next() {
            None => {}
            Some(TokenTree::Punct(p)) if p.as_char() == ',' && args.next().is_none() => {}
            _ => return None,
        }
        self.environment(name.value(), root, dir, template)
    }

    fn environment(&mut self, name: String, root: &Path, dir: &Path, template: bool) -> Option<()> {
        if name.is_empty() || name.contains(['\0', '=']) {
            return None;
        }
        // Cargo supplies these values independently of the parent process.
        // A dependency's macro templates (such as dst_test!) expand
        // in the caller, outside this lexical scan.
        if matches!(
            name.as_str(),
            "CARGO_MANIFEST_DIR" | "CARGO_MANIFEST_PATH" | "OUT_DIR" | "CARGO_TARGET_TMPDIR"
        ) && (root == self.roots[0] || !template)
        {
            self.location_reads.insert(dir.to_owned());
        }
        self.env.insert(name);
        (self.env.len() <= 1024).then_some(())
    }

    pub(super) fn rust(&mut self, root: &Path, file: &Path, bytes: &[u8]) -> Option<()> {
        let dir = file.parent()?;
        let text = std::str::from_utf8(bytes).ok()?;
        if !candidate(text) {
            return Some(());
        }
        self.rust_bytes = self.rust_bytes.checked_sub(text.len())?;
        (text.len() <= 1024 * 1024).then_some(())?;
        let mut pending = vec![(text.parse::<TokenStream>().ok()?, false, false, false)];
        while let Some((stream, attribute, template, callee)) = pending.pop() {
            let mut tokens = stream.into_iter().peekable();
            while let Some(token) = tokens.next() {
                if let TokenTree::Group(group) = token {
                    // The function name can be wrapped in more than one
                    // group, as in ((std::env::var))("STRICT").
                    let called = match tokens.peek() {
                        Some(TokenTree::Group(args)) => args.delimiter() == Delimiter::Parenthesis,
                        None => callee,
                        _ => false,
                    };
                    let attr = attribute || group.delimiter() == Delimiter::Bracket;
                    pending.push((group.stream(), attr, template, called));
                    continue;
                }
                let TokenTree::Ident(id) = token else {
                    continue;
                };
                let id = id.unraw();
                if id == "var" || id == "var_os" {
                    if let Some(TokenTree::Group(args)) = tokens.peek()
                        && args.delimiter() == Delimiter::Parenthesis
                    {
                        self.runtime_environment(args.stream(), root, dir, template)?;
                    } else if callee && tokens.peek().is_none()
                        || tokens.next_if(punct(':')).is_some()
                            && tokens.next_if(punct(':')).is_some()
                            && tokens.next_if(punct('<')).is_some()
                    {
                        // Parentheses or explicit type arguments separate
                        // the name from the call. Decline ambiguous reads.
                        return None;
                    }
                    continue;
                }
                let Some(TokenTree::Punct(op)) = tokens.peek() else {
                    continue;
                };
                let input = match op.as_char() {
                    '=' if attribute && id == "path" => tokens.nth(1)?,
                    '!' if id == "env" || id == "option_env" => {
                        let TokenTree::Group(args) = tokens.nth(1)? else {
                            return None;
                        };
                        let mut args = args.stream().into_iter();
                        let name = syn::parse2::<syn::LitStr>(args.next()?.into()).ok()?;
                        self.environment(name.value(), root, dir, template)?;
                        if args.next().is_some() {
                            // env! can include a custom diagnostic.
                            pending.push((args.collect(), false, template, false));
                        }
                        continue;
                    }
                    '!' if id == "macro_rules" => {
                        let TokenTree::Group(body) = tokens.nth(2)? else {
                            return None;
                        };
                        pending.push((body.stream(), false, true, false));
                        continue;
                    }
                    '!' if id == "include" || id == "include_str" || id == "include_bytes" => {
                        let TokenTree::Group(args) = tokens.nth(1)? else {
                            return None;
                        };
                        let arg = args.stream().into_iter().next()?;
                        // A macro definition can refer to its parameters.
                        if template && !matches!(arg, TokenTree::Literal(_)) {
                            continue;
                        }
                        arg
                    }
                    _ => continue,
                };
                let path = syn::parse2::<syn::LitStr>(input.into()).ok()?;
                let source = self.local(root, dir, &path.value())?;
                if id == "path" || id == "include" {
                    self.sources
                        .entry(file.to_owned())
                        .or_default()
                        .push(source);
                }
            }
        }
        Some(())
    }
}
