//! What the tokens of a declaration say about the code in it. Macro bodies
//! and macro arguments are plain tokens to the parser, so everything is read
//! from tokens and nothing depends on where it stands.
use super::names::MACROS;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::{BTreeSet, HashSet};
use syn::UseTree;

#[derive(Clone, Copy, Default)]
pub(super) struct Traits {
    pub unsafety: bool,
    pub loops: bool,
    pub awaits: bool,
    /// Has `async` code.
    pub futures: bool,
    pub conditional: bool,
    /// Names a memory ordering weaker than `SeqCst`.
    pub weak: bool,
    /// Declares a function, or has a `fn` that a macro completes.
    pub declares: bool,
    /// A path starting with `tokio` can name a local module instead.
    pub local_tokio: bool,
}

/// One name that a `use` declaration brings in.
#[derive(Clone)]
pub(super) struct Import {
    /// The name in this file, or None for `*`.
    pub name: Option<String>,
    pub path: Vec<String>,
}

impl Import {
    /// The same import as a declaration of its own.
    pub fn declaration(&self) -> String {
        let word = |name: &String| match syn::parse_str::<syn::Ident>(name) {
            Err(_) if !["_", "self", "super", "crate"].contains(&name.as_str()) => {
                format!("r#{name}")
            }
            _ => name.clone(),
        };
        let path: Vec<_> = self.path.iter().map(word).collect();
        let path = path.join("::");
        match &self.name {
            None => format!("use {path}::*;"),
            Some(name) if self.path.last() == Some(name) => format!("use {path};"),
            Some(name) => format!("use {path} as {};", word(name)),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Mentions {
    pub names: HashSet<String>,
    /// First segments of paths such as `rand::random`.
    pub roots: BTreeSet<String>,
    /// Paths with several segments, as written.
    pub paths: BTreeSet<Vec<String>>,
    /// Names that stand alone in the arguments of a macro of this file. The
    /// macro can put them into any path.
    pub loose: BTreeSet<String>,
    /// Paths of the macros that are called.
    pub macros: BTreeSet<Vec<String>>,
    /// Names of `macro_rules!` declarations.
    pub declared: HashSet<String>,
    pub functions: HashSet<String>,
    /// Names that are called or stand in a path, unlike a field.
    pub called: HashSet<String>,
    pub imports: Vec<Import>,
    /// Statics with their type, or None if a macro completes it.
    pub statics: Vec<(String, Option<syn::Type>)>,
    /// `extern crate` declarations as written.
    pub crates: BTreeSet<String>,
    /// Why some tokens cannot be followed.
    pub unknown: Option<String>,
    pub traits: Traits,
}

/// Words that can stand before a path or a negation without being part of it.
const KEYWORDS: [&str; 24] = [
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "for", "if", "impl", "in",
    "let", "loop", "match", "move", "mut", "ref", "return", "static", "type", "use", "where",
    "while",
];

/// Every name in a `use` tree.
pub(super) fn imports(tree: &UseTree, prefix: &[String], out: &mut Vec<Import>) {
    let joined = |id: &syn::Ident| [prefix, &[plain(id)]].concat();
    let mut add = |name: Option<String>, path| out.push(Import { name, path });
    match tree {
        UseTree::Path(p) => imports(&p.tree, &joined(&p.ident), out),
        UseTree::Name(n) if n.ident == "self" => add(prefix.last().cloned(), prefix.to_vec()),
        UseTree::Name(n) => add(Some(plain(&n.ident)), joined(&n.ident)),
        UseTree::Rename(r) if r.ident == "self" => add(Some(plain(&r.rename)), prefix.to_vec()),
        UseTree::Rename(r) => add(Some(plain(&r.rename)), joined(&r.ident)),
        UseTree::Glob(_) => add(None, prefix.to_vec()),
        UseTree::Group(g) => g.items.iter().for_each(|tree| imports(tree, prefix, out)),
    }
}

/// `r#type` and `type` name the same thing.
fn plain(id: &impl ToString) -> String {
    id.to_string().trim_start_matches("r#").to_owned()
}

impl Mentions {
    pub fn new(stream: TokenStream) -> Self {
        let mut mentions = Self::default();
        mentions.read(stream, false);
        mentions
    }

    pub fn join(&mut self, other: &Self) {
        self.names.extend(other.names.iter().cloned());
        self.roots.extend(other.roots.iter().cloned());
        self.paths.extend(other.paths.iter().cloned());
        self.loose.extend(other.loose.iter().cloned());
        self.macros.extend(other.macros.iter().cloned());
        self.declared.extend(other.declared.iter().cloned());
        self.functions.extend(other.functions.iter().cloned());
        self.called.extend(other.called.iter().cloned());
        self.imports.extend(other.imports.iter().cloned());
        self.statics.extend(other.statics.iter().cloned());
        self.crates.extend(other.crates.iter().cloned());
        if self.unknown.is_none() {
            self.unknown.clone_from(&other.unknown);
        }
        self.traits.unsafety |= other.traits.unsafety;
        self.traits.loops |= other.traits.loops;
        self.traits.awaits |= other.traits.awaits;
        self.traits.futures |= other.traits.futures;
        self.traits.conditional |= other.traits.conditional;
        self.traits.weak |= other.traits.weak;
        self.traits.declares |= other.traits.declares;
        self.traits.local_tokio |= other.traits.local_tokio;
    }

    /// `arguments` is true inside a call of a macro that is not from std.
    fn read(&mut self, stream: TokenStream, arguments: bool) {
        let tokens: Vec<_> = stream.into_iter().collect();
        let at = |i: Option<usize>| i.and_then(|i| tokens.get(i));
        let punct = |i: Option<usize>, ch: char| {
            at(i).is_some_and(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ch))
        };
        let word = |i: Option<usize>| match at(i) {
            Some(TokenTree::Ident(id)) => Some(plain(id)),
            _ => None,
        };
        // In `impl Trait for Type`, `for` is not a loop.
        let mut header = false;
        let mut next = 0;
        for (i, token) in tokens.iter().enumerate() {
            if i < next {
                continue;
            }
            let before = |n| i.checked_sub(n);
            let after = |n| Some(i + n);
            let id = match token {
                TokenTree::Group(group) => {
                    header &= group.delimiter() != Delimiter::Brace;
                    let first = group.stream().into_iter().next();
                    let attribute = group.delimiter() == Delimiter::Bracket
                        && (punct(before(1), '#')
                            || punct(before(1), '!') && punct(before(2), '#'));
                    self.traits.conditional |= attribute
                        && matches!(first, Some(TokenTree::Ident(id)) if id == "cfg" || id == "cfg_attr");
                    let called = word(before(2)).filter(|_| punct(before(1), '!'));
                    let own = called.is_some_and(|name| {
                        !MACROS.contains(&name.as_str()) && !KEYWORDS.contains(&name.as_str())
                    });
                    self.read(group.stream(), arguments || own);
                    continue;
                }
                TokenTree::Ident(id) => id,
                TokenTree::Punct(p) => {
                    header &= p.as_char() != ';';
                    continue;
                }
                TokenTree::Literal(_) => continue,
            };
            let raw = id.to_string().starts_with("r#");
            let id = plain(id);
            // A macro variable stands for tokens that the call spells out.
            if punct(before(1), '$') && id != "crate" {
                continue;
            }
            // `a::b` and `Vec::<u8>::new` continue a path. `::std` starts one.
            let nested = punct(before(1), ':')
                && punct(before(2), ':')
                && match at(before(3)) {
                    Some(TokenTree::Ident(id)) => !KEYWORDS.iter().any(|k| id == k),
                    Some(TokenTree::Punct(p)) => p.as_char() == '>',
                    _ => false,
                };
            let lifetime = punct(before(1), '\'');
            let arguments_follow = matches!(at(after(1)), Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis);
            let turbofish = punct(after(1), ':') && punct(after(2), ':');
            if arguments_follow || turbofish || nested {
                self.called.insert(id.clone());
            }
            match id.as_str() {
                _ if raw || lifetime => {}
                "Relaxed" | "Acquire" | "Release" | "AcqRel" => self.traits.weak = true,
                "unsafe" | "no_mangle" | "export_name" | "link_section" => {
                    self.traits.unsafety = true;
                }
                "while" | "loop" => self.traits.loops = true,
                "impl" => header = true,
                // for<'a> introduces lifetimes, not iteration.
                "for" if header => header = false,
                "for" => self.traits.loops |= !punct(after(1), '<'),
                "await" => self.traits.awaits = true,
                "async" => self.traits.futures = true,
                "mod" => self.traits.local_tokio |= word(after(1)).as_deref() == Some("tokio"),
                "cfg" => self.traits.conditional |= punct(after(1), '!'),
                "fn" => {
                    // Without a name, `fn(u8)` is a type.
                    self.traits.declares |= !arguments_follow;
                    self.functions.extend(word(after(1)));
                }
                "macro_rules" if punct(after(1), '!') => self.declared.extend(word(after(2))),
                "extern" if word(after(1)).as_deref() == Some("crate") => {
                    let words = (i..tokens.len()).map_while(|i| word(Some(i)));
                    self.crates.insert(words.collect::<Vec<_>>().join(" "));
                }
                "static" => self.read_static(&tokens[i + 1..]),
                "use" if !punct(after(1), '<') => {
                    next = (i..tokens.len())
                        .find(|i| punct(Some(*i), ';'))
                        .unwrap_or(tokens.len());
                    self.read_use(&tokens[i + 1..next]);
                    continue;
                }
                _ => {}
            }
            if !nested {
                let mut path = vec![id.clone()];
                let mut end = i + 1;
                while punct(Some(end), ':')
                    && punct(Some(end + 1), ':')
                    && let Some(id) = word(Some(end + 2))
                {
                    path.push(id);
                    end += 3;
                }
                // `size_of::<T>` is one name with a type argument.
                let open = punct(Some(end), ':')
                    && punct(Some(end + 1), ':')
                    && !punct(Some(end + 2), '<');
                let longer = path.len() > 1 || open;
                if punct(Some(end), '!')
                    && matches!(at(Some(end + 1)), Some(TokenTree::Group(_)))
                    && !KEYWORDS.contains(&path[path.len() - 1].as_str())
                {
                    self.macros.insert(path.clone());
                }
                if longer {
                    self.roots.insert(id.clone());
                    self.paths.insert(path);
                } else if arguments && !punct(before(1), '.') {
                    self.loose.insert(id.clone());
                }
            }
            self.names.insert(id);
        }
    }

    fn read_use(&mut self, tokens: &[TokenTree]) {
        let is_colon = |t: &&TokenTree| matches!(t, TokenTree::Punct(p) if p.as_char() == ':');
        let global = tokens.iter().take_while(is_colon).count();
        let tree = tokens[global..].iter().cloned().collect();
        let Ok(tree) = syn::parse2::<UseTree>(tree) else {
            self.unknown = Some("has a `use` that only a macro completes".into());
            return;
        };
        let start = self.imports.len();
        imports(&tree, &[], &mut self.imports);
        for import in &self.imports[start..] {
            self.roots.extend(import.path.first().cloned());
            self.names.extend(import.path.iter().cloned());
            self.names.extend(import.name.clone());
        }
    }

    /// Reads what follows the word `static`.
    fn read_static(&mut self, tokens: &[TokenTree]) {
        let is = |token: Option<&TokenTree>, ch: char| matches!(token, Some(TokenTree::Punct(p)) if p.as_char() == ch);
        let (name, ty) = match tokens {
            // `static || {}` and `static move || {}` are closures.
            [TokenTree::Punct(p), ..] if p.as_char() == '|' => return,
            [TokenTree::Ident(id), ..] if id == "move" || id == "async" => return,
            [TokenTree::Ident(id), rest @ ..] if is(rest.first(), ':') => {
                let end = rest
                    .iter()
                    .position(|t| is(Some(t), '=') || is(Some(t), ';'));
                let ty = rest[1..end.unwrap_or(rest.len())].iter().cloned();
                (id.to_string(), syn::parse2(ty.collect()).ok())
            }
            // `static mut NAME` and names that a macro fills in.
            _ => {
                let mut words = tokens.iter().filter_map(|t| match t {
                    TokenTree::Ident(id) if id != "mut" && id != "ref" => Some(id.to_string()),
                    _ => None,
                });
                (words.next().unwrap_or_default(), None)
            }
        };
        self.statics.push((name, ty));
    }
}
