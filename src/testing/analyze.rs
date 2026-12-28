//! Decide, per function, whether it belongs to the proof language, how it
//! can be tested and what the test program must contain. Everything that
//! cannot be tested is reported with a reason. Nothing is skipped silently.
use super::{
    Class,
    asynchronous::{self, Overlap},
    contract::{self, Contracts},
    types::{self, Param, Pass, Types},
};
use crate::Error;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Range,
};
use syn::{
    Attribute, Block, FnArg, ImplItem, Item, Pat, ReturnType, Signature, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(super) struct Function {
    pub name: String,
    pub line: usize,
    /// Byte range in the original file, including attributes.
    pub range: Range<usize>,
    /// Why the proof commands exclude it, or None when they accept it.
    pub outside_proof: Option<String>,
    /// False for modules, traits and macros, listed because they can hold
    /// functions.
    pub callable: bool,
    pub plan: Result<Plan, String>,
}

pub(super) struct Plan {
    pub classes: Vec<Class>,
    pub params: Vec<Param>,
    pub owner: Option<String>,
    pub contracts: Contracts,
    pub unsafe_call: bool,
    /// Set for an `async fn`, and for others that use a replaced type.
    pub overlap: Option<Overlap>,
    /// Top-level items this function needs, including its own.
    pub items: BTreeSet<usize>,
}

pub(super) struct File {
    /// The source without contracts, at unchanged byte and line positions.
    pub text: String,
    pub items: Vec<Range<usize>>,
    /// The names each item declares.
    pub names: Vec<Vec<String>>,
    pub functions: Vec<Function>,
    pub types: Types,
    /// The byte order mark that syn leaves out of its positions.
    pub offset: usize,
    /// What the proof commands accept.
    pub scan: crate::Scan,
}

/// What the tokens of a declaration say about how it runs.
#[derive(Clone, Copy, Default)]
pub(super) struct Traits {
    unsafety: bool,
    loops: bool,
    pub awaits: bool,
    concurrent: bool,
    conditional: bool,
    /// Names a memory ordering weaker than `SeqCst`.
    pub weak: bool,
}

impl Traits {
    fn join(&mut self, other: Self) {
        self.unsafety |= other.unsafety;
        self.loops |= other.loops;
        self.awaits |= other.awaits;
        self.concurrent |= other.concurrent;
        self.conditional |= other.conditional;
        self.weak |= other.weak;
    }
}

#[derive(Clone, Default)]
pub(super) struct Mentions {
    pub names: HashSet<String>,
    /// First segments of paths such as `rand::random`.
    roots: HashSet<String>,
    /// Paths with several segments, as written.
    pub paths: HashSet<Vec<String>>,
    /// Macros that are called, without their path.
    pub macros: HashSet<String>,
    pub traits: Traits,
}

/// Words that can stand before a path or a negation without being part of it.
const KEYWORDS: [&str; 24] = [
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "for", "if", "impl", "in",
    "let", "loop", "match", "move", "mut", "ref", "return", "static", "type", "use", "where",
    "while",
];

impl Mentions {
    fn new(stream: TokenStream) -> Self {
        let mut mentions = Self::default();
        mentions.read(stream);
        mentions
    }

    // Look inside macro arguments too. They are plain tokens to the parser.
    fn read(&mut self, stream: TokenStream) {
        let tokens: Vec<_> = stream.into_iter().collect();
        let punct = |i: Option<usize>, ch: char| {
            i.and_then(|i| tokens.get(i))
                .is_some_and(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ch))
        };
        for (i, token) in tokens.iter().enumerate() {
            let id = match token {
                TokenTree::Group(group) => {
                    let first = group.stream().into_iter().next();
                    let attribute = group.delimiter() == Delimiter::Bracket
                        && (punct(i.checked_sub(1), '#')
                            || punct(i.checked_sub(1), '!') && punct(i.checked_sub(2), '#'));
                    self.traits.conditional |= attribute
                        && matches!(first, Some(TokenTree::Ident(id)) if id == "cfg" || id == "cfg_attr");
                    self.read(group.stream());
                    continue;
                }
                TokenTree::Ident(id) => id.to_string(),
                _ => continue,
            };
            let id = id.trim_start_matches("r#").to_owned();
            // A macro variable stands for tokens that the call spells out.
            if punct(i.checked_sub(1), '$') && id != "crate" {
                continue;
            }
            // `a::b` and `Vec::<u8>::new` continue a path. `::std` starts one.
            let nested = punct(i.checked_sub(1), ':')
                && punct(i.checked_sub(2), ':')
                && match i.checked_sub(3).and_then(|i| tokens.get(i)) {
                    Some(TokenTree::Ident(id)) => !KEYWORDS.iter().any(|k| id == k),
                    Some(TokenTree::Punct(p)) => p.as_char() == '>',
                    _ => false,
                };
            match id.as_str() {
                "Relaxed" | "Acquire" | "Release" | "AcqRel" => self.traits.weak = true,
                "unsafe" => self.traits.unsafety = true,
                "while" | "loop" => self.traits.loops = true,
                // for<'a> introduces lifetimes, not iteration.
                "for" => self.traits.loops |= !punct(Some(i + 1), '<'),
                "await" => self.traits.awaits = true,
                "async" => self.traits.concurrent = true,
                "cfg" => self.traits.conditional |= punct(Some(i + 1), '!'),
                "spawn" | "scope" | "Builder" => {
                    self.traits.concurrent |= nested
                        && (punct(i.checked_sub(4), '$')
                            || matches!(i.checked_sub(3).and_then(|i| tokens.get(i)),
                                Some(TokenTree::Ident(id)) if id == "thread"));
                }
                _ => {}
            }
            if !nested {
                let mut path = vec![id.clone()];
                let mut next = i + 1;
                while punct(Some(next), ':')
                    && punct(Some(next + 1), ':')
                    && let Some(TokenTree::Ident(id)) = tokens.get(next + 2)
                {
                    path.push(id.to_string().trim_start_matches("r#").to_owned());
                    next += 3;
                }
                if punct(Some(next), '!')
                    && matches!(tokens.get(next + 1), Some(TokenTree::Group(_)))
                    && !KEYWORDS.contains(&path[path.len() - 1].as_str())
                {
                    self.macros.extend(path.last().cloned());
                }
                if punct(Some(i + 1), ':') && punct(Some(i + 2), ':') {
                    self.roots.insert(id.clone());
                    self.paths.insert(path);
                }
            }
            self.names.insert(id);
        }
    }
}

/// Local name to full path for every import that is not a glob.
pub(super) fn imports(tree: &UseTree, prefix: &[String], out: &mut HashMap<String, Vec<String>>) {
    let joined = |id: &syn::Ident| {
        let mut path = prefix.to_vec();
        path.push(id.to_string());
        path
    };
    match tree {
        UseTree::Path(p) => imports(&p.tree, &joined(&p.ident), out),
        UseTree::Name(n) if n.ident == "self" => {
            if let Some(last) = prefix.last() {
                out.insert(last.clone(), prefix.to_vec());
            }
        }
        UseTree::Name(n) => drop(out.insert(n.ident.to_string(), joined(&n.ident))),
        UseTree::Rename(r) if r.ident == "self" => {
            out.insert(r.rename.to_string(), prefix.to_vec());
        }
        UseTree::Rename(r) => drop(out.insert(r.rename.to_string(), joined(&r.ident))),
        UseTree::Group(g) => g.items.iter().for_each(|tree| imports(tree, prefix, out)),
        UseTree::Glob(_) => {}
    }
}

fn roots(tree: &UseTree, out: &mut HashSet<String>) {
    match tree {
        UseTree::Path(p) => drop(out.insert(p.ident.to_string())),
        UseTree::Name(n) => drop(out.insert(n.ident.to_string())),
        UseTree::Rename(r) => drop(out.insert(r.ident.to_string())),
        UseTree::Group(g) => g.items.iter().for_each(|tree| roots(tree, out)),
        UseTree::Glob(_) => {}
    }
}

/// The path before every `*` in an import.
fn globs(tree: &UseTree, prefix: &[String], out: &mut Vec<Vec<String>>) {
    match tree {
        UseTree::Glob(_) => out.push(prefix.to_vec()),
        UseTree::Path(p) => {
            let mut path = prefix.to_vec();
            path.push(p.ident.to_string());
            globs(&p.tree, &path, out);
        }
        UseTree::Group(g) => g.items.iter().for_each(|tree| globs(tree, prefix, out)),
        _ => {}
    }
}

/// A function body, macro or initializer that other code can reach by name.
struct Unit {
    name: Option<String>,
    mentions: Mentions,
}

/// One top-level item and what it takes to keep it in the test program.
pub(super) struct Node {
    names: Vec<String>,
    /// Names or imports that cannot be looked up are always kept.
    always: bool,
    pub mentions: Mentions,
    roots: HashSet<String>,
    units: Vec<Unit>,
    foreign: bool,
    pub kind: Kind,
}

/// Items that tests of async code treat differently.
pub(super) enum Kind {
    /// Full imported paths, and the paths before a `*`.
    Use(Vec<Vec<String>>, Vec<Vec<String>>),
    ExternCrate,
    /// A static that keeps a value from one run to the next.
    State(String),
    MacroRules(String),
    Other,
}

fn node(item: &Item, read: &dyn Fn(Range<usize>) -> Mentions) -> Node {
    let mut names = Vec::new();
    let mut units = Vec::new();
    let mut paths = HashSet::new();
    let (mut always, mut foreign) = (false, false);
    let mut kind = Kind::Other;
    let mut whole = read(item.span().byte_range());
    let body = |sig: &Signature, block: &Block| {
        read(sig.span().byte_range().start..block.span().byte_range().end)
    };
    match item {
        Item::Fn(f) => {
            names.push(f.sig.ident.to_string());
            units.push(Unit {
                name: Some(f.sig.ident.to_string()),
                mentions: body(&f.sig, &f.block),
            });
        }
        Item::Impl(block) => {
            names.extend(read(block.self_ty.span().byte_range()).names);
            for member in &block.items {
                if let ImplItem::Fn(f) = member {
                    // Operators, drops and coercions call trait methods
                    // without naming them, so those count as reached.
                    let name = f.sig.ident.to_string();
                    units.push(Unit {
                        name: block.trait_.is_none().then_some(name),
                        mentions: body(&f.sig, &f.block),
                    });
                }
            }
        }
        Item::Use(u) => {
            let mut map = HashMap::new();
            imports(&u.tree, &[], &mut map);
            // In `use std::{cell::Cell}`, `cell` is not the root of a path.
            whole.roots.clear();
            whole.paths.clear();
            roots(&u.tree, &mut paths);
            let mut all = Vec::new();
            globs(&u.tree, &[], &mut all);
            always = !all.is_empty();
            kind = Kind::Use(map.values().cloned().collect(), all);
            names.extend(map.into_keys());
        }
        Item::Macro(m) => match &m.ident {
            Some(id) => {
                names.push(id.to_string());
                kind = Kind::MacroRules(id.to_string());
                units.push(Unit {
                    name: Some(id.to_string()),
                    mentions: whole.clone(),
                });
            }
            // This may declare anything, including functions.
            None => always = true,
        },
        Item::ForeignMod(m) => {
            foreign = true;
            for member in &m.items {
                match member {
                    syn::ForeignItem::Fn(f) => names.push(f.sig.ident.to_string()),
                    syn::ForeignItem::Static(s) => names.push(s.ident.to_string()),
                    _ => always = true,
                }
            }
        }
        Item::Const(syn::ItemConst { ident, .. })
        | Item::Static(syn::ItemStatic { ident, .. })
        | Item::Trait(syn::ItemTrait { ident, .. }) => {
            names.push(ident.to_string());
            if let Item::Static(s) = item
                && (matches!(s.mutability, syn::StaticMutability::Mut(_))
                    || !types::constant(&s.ty))
            {
                kind = Kind::State(ident.to_string());
            }
            units.push(Unit {
                name: Some(ident.to_string()),
                mentions: whole.clone(),
            });
        }
        Item::Enum(syn::ItemEnum { ident, .. })
        | Item::Struct(syn::ItemStruct { ident, .. })
        | Item::Type(syn::ItemType { ident, .. })
        | Item::Union(syn::ItemUnion { ident, .. }) => names.push(ident.to_string()),
        Item::Mod(m) => {
            names.push(m.ident.to_string());
            units.push(Unit {
                name: Some(m.ident.to_string()),
                mentions: whole.clone(),
            });
        }
        Item::ExternCrate(e) => {
            paths.insert(e.ident.to_string());
            always = true;
            kind = Kind::ExternCrate;
        }
        _ => always = true,
    }
    Node {
        names,
        always,
        mentions: whole,
        roots: paths,
        units,
        foreign,
        kind,
    }
}

/// Whatever the kept items name, plus the impls of kept types.
fn closure(nodes: &[Option<Node>], own: usize, start: &HashSet<String>) -> BTreeSet<usize> {
    let mut kept = BTreeSet::new();
    let mut wanted = start.clone();
    loop {
        let before = kept.len();
        for (i, node) in nodes.iter().enumerate() {
            let Some(node) = node else { continue };
            let named = i == own || node.always || node.names.iter().any(|n| wanted.contains(n));
            if named && kept.insert(i) {
                wanted.extend(node.mentions.names.iter().cloned());
            }
        }
        if kept.len() == before {
            return kept;
        }
    }
}

fn reach(nodes: &[Option<Node>], items: &BTreeSet<usize>, start: &Mentions) -> Traits {
    let mut traits = start.traits;
    let mut wanted = start.names.clone();
    let mut seen = HashSet::new();
    loop {
        let before = seen.len();
        for &i in items {
            for (j, unit) in nodes[i].iter().flat_map(|node| &node.units).enumerate() {
                let reached = unit.name.as_ref().is_none_or(|name| wanted.contains(name));
                if reached && seen.insert((i, j)) {
                    traits.join(unit.mentions.traits);
                    wanted.extend(unit.mentions.names.iter().cloned());
                }
            }
        }
        if seen.len() == before {
            return traits;
        }
    }
}

struct Site<'a> {
    item: usize,
    owner: Option<String>,
    attrs: &'a [Attribute],
    sig: &'a Signature,
    block: &'a Block,
}

struct Analysis<'a> {
    original: &'a str,
    text: &'a str,
    nodes: &'a [Option<Node>],
    types: &'a Types,
}

impl Analysis<'_> {
    fn plan(&self, site: Site<'_>) -> Result<Plan, String> {
        let sig = site.sig;
        if sig.variadic.is_some() {
            return Err("variadic functions have no input generator".into());
        }
        if sig.generics.type_params().next().is_some()
            || sig.generics.const_params().next().is_some()
        {
            return Err("generic functions need a concrete type, which cannot be guessed".into());
        }
        let contracts = contract::parse(site.attrs, self.original)?;
        let body = sig.span().byte_range().start..site.block.span().byte_range().end;
        let mentions = read(self.text, body);
        let mut names = mentions.names.clone();
        names.extend(contracts.names());
        let items = closure(self.nodes, site.item, &names);
        let asynchronous = sig.asyncness.is_some();
        let kept: Vec<_> = items
            .iter()
            .filter_map(|&i| self.nodes[i].as_ref())
            .collect();
        // Only the program for async functions replaces tokio.
        let replaced = asynchronous || asynchronous::tokio(&kept);
        self.self_contained(&items, replaced)?;

        let mut params = Vec::new();
        for arg in &sig.inputs {
            params.push(match arg {
                FnArg::Receiver(receiver) => {
                    let owner = site.owner.as_deref().ok_or("a receiver needs an owner")?;
                    self.types.receiver(receiver, owner)?
                }
                FnArg::Typed(arg) => match &*arg.pat {
                    Pat::Ident(id) if id.by_ref.is_none() && id.subpat.is_none() => {
                        let name = id.ident.to_string();
                        let owner = site.owner.as_deref();
                        let mut param = self.types.param(&name, &arg.ty, owner)?;
                        if sig.asyncness.is_some() && self.types.counted(&arg.ty) {
                            param.pass = Pass::Counted;
                        }
                        param
                    }
                    _ => return Err("arguments need a plain name".into()),
                },
            });
        }
        if let ReturnType::Type(_, ty) = &sig.output {
            if types::opaque(ty) {
                return Err("a contract cannot use an `impl Trait` result".into());
            }
            if params.iter().any(Param::mutable) && types::borrows(ty) {
                return Err("the result may borrow from a mutable argument".into());
            }
        }

        // Contracts run too, so unsafe code they reach needs the same tests.
        let start = Mentions { names, ..mentions };
        let traits = reach(self.nodes, &items, &start);
        let unsafe_call = matches!(sig.safety, syn::Safety::Unsafe(_));
        let mut classes = Vec::new();
        if traits.loops {
            classes.push(Class::Loop);
        }
        if traits.unsafety || unsafe_call {
            classes.push(Class::Unsafe);
        }
        if replaced {
            asynchronous::refuse(&kept, self.types)?;
        }
        let mut overlap = replaced.then(Overlap::default);
        if asynchronous {
            classes.push(Class::Async);
            overlap = Some(Overlap::new(
                &kept, self.types, &params, &contracts, &start, traits,
            ));
        } else if traits.concurrent || traits.awaits {
            return Err("a synchronous function that starts threads or futures cannot be tested, because their order cannot be controlled".into());
        } else if contracts.invariant.is_some() {
            return Err("cancel_invariant only applies to an async function".into());
        }
        if classes.is_empty() {
            classes.push(Class::Other);
        }
        Ok(Plan {
            classes,
            params,
            owner: site.owner,
            contracts,
            unsafe_call,
            overlap,
            items,
        })
    }

    /// The test program contains this file only.
    fn self_contained(&self, items: &BTreeSet<usize>, tokio: bool) -> Result<(), String> {
        for node in items.iter().filter_map(|&i| self.nodes[i].as_ref()) {
            if node.foreign {
                return Err("depends on a function from another language".into());
            }
            if node.mentions.traits.conditional {
                return Err("depends on code selected by cfg".into());
            }
            // A lowercase root that nothing here declares is a crate.
            let unknown = node.mentions.roots.iter().filter(|root| {
                root.starts_with(|c: char| c.is_lowercase()) && !self.types.primitive(root)
            });
            for root in node.roots.iter().chain(unknown) {
                if matches!(root.as_str(), "crate" | "super") {
                    return Err(
                        "depends on the enclosing crate, which is not in the test program".into(),
                    );
                }
                let known = matches!(root.as_str(), "std" | "core" | "alloc" | "self")
                    || tokio && root == "tokio"
                    || self.types.declared.contains(root)
                    || self.types.imported(root);
                if !known {
                    return Err(format!(
                        "depends on `{root}`, which is not in the test program"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn read(text: &str, range: Range<usize>) -> Mentions {
    // The whole file already parsed, so any whole declaration does too.
    Mentions::new(text[range].parse().unwrap_or_default())
}

#[derive(Default)]
struct Removable(Vec<Range<usize>>);

impl<'ast> Visit<'ast> for Removable {
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        if contract::removable(attr) {
            self.0.push(attr.span().byte_range());
        }
        visit::visit_attribute(self, attr);
    }
}

/// Overwrite a range with spaces. Later positions and all lines stay valid.
pub(super) fn blank(text: &mut [u8], range: Range<usize>) {
    for byte in &mut text[range] {
        if !matches!(byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

/// Every function in the file, in source order.
pub(super) fn analyze(source: &str) -> Result<File, Error> {
    let scan = crate::scan(source, None)?;
    let original = source.strip_prefix('\u{feff}').unwrap_or(source);
    let offset = source.len() - original.len();
    let file = syn::parse_file(original)?;
    if file.shebang.is_some() {
        return Err(Error::Input(
            "a script with a shebang cannot be tested".into(),
        ));
    }
    let mut removable = Removable::default();
    removable.visit_file(&file);
    let mut bytes = original.as_bytes().to_vec();
    for range in removable.0 {
        blank(&mut bytes, range);
    }
    for attr in &file.attrs {
        if !["doc", "allow", "warn", "deny", "forbid", "expect"]
            .iter()
            .any(|n| attr.path().is_ident(n))
        {
            return Err(Error::Input("unsupported crate or module attribute".into()));
        }
    }
    let text = String::from_utf8(bytes).map_err(|_| Error::Input("invalid source range".into()))?;
    let types = Types::new(&text, &file.items);
    let nodes: Vec<_> = file
        .items
        .iter()
        .map(|item| {
            (!crate::input::test_module(item)).then(|| node(item, &|range| read(&text, range)))
        })
        .collect();
    let analysis = Analysis {
        original,
        text: &text,
        nodes: &nodes,
        types: &types,
    };
    let mut functions: Vec<Function> = Vec::new();
    let mut add = |name: String, line, range: Range<usize>, callable, plan| {
        let start = range.start + offset;
        let outside_proof = if scan.targets.iter().any(|t| t.start == start) {
            None
        } else {
            let reason = scan
                .excluded
                .iter()
                .find(|e| e.line == line && (e.name == name || e.kind == "impl"))
                .map_or("outside the proof language", |e| e.reason.as_str());
            Some(reason.to_owned())
        };
        functions.push(Function {
            name,
            line,
            range: start..range.end + offset,
            outside_proof,
            callable,
            plan,
        });
    };
    for (i, item) in file.items.iter().enumerate() {
        let span = item.span();
        let (line, range) = (span.start().line, span.byte_range());
        match item {
            Item::Fn(f) => {
                let plan = analysis.plan(Site {
                    item: i,
                    owner: None,
                    attrs: &f.attrs,
                    sig: &f.sig,
                    block: &f.block,
                });
                add(f.sig.ident.to_string(), line, range, true, plan);
            }
            Item::Impl(block) => {
                let owner = match &*block.self_ty {
                    syn::Type::Path(p) if p.qself.is_none() => p.path.get_ident(),
                    _ => None,
                };
                let shown = owner.map_or_else(
                    || original[block.self_ty.span().byte_range()].to_owned(),
                    |id| id.to_string(),
                );
                for member in &block.items {
                    let ImplItem::Fn(f) = member else { continue };
                    let span = f.span();
                    let plan = if block.trait_.is_some() {
                        Err(
                            "trait implementations are not selected. Test the function they call"
                                .into(),
                        )
                    } else if owner.is_none() || !block.generics.params.is_empty() {
                        Err("methods need a plain type from this file".into())
                    } else if !block
                        .attrs
                        .iter()
                        .all(|a| contract::removable(a) || a.path().is_ident("doc"))
                    {
                        Err("its impl block has an unsupported attribute".into())
                    } else {
                        analysis.plan(Site {
                            item: i,
                            owner: Some(shown.clone()),
                            attrs: &f.attrs,
                            sig: &f.sig,
                            block: &f.block,
                        })
                    };
                    let name = format!("{shown}::{}", f.sig.ident);
                    add(name, span.start().line, span.byte_range(), true, plan);
                }
            }
            // These can hold functions that the loop above never sees.
            Item::Mod(m) if !crate::input::test_module(item) => {
                let reason = "functions inside a module are not selected".to_owned();
                add(format!("mod {}", m.ident), line, range, false, Err(reason));
            }
            Item::Trait(t)
                if t.items
                    .iter()
                    .any(|m| matches!(m, syn::TraitItem::Fn(f) if f.default.is_some())) =>
            {
                let reason = "default trait methods need a concrete type".to_owned();
                add(
                    format!("trait {}", t.ident),
                    line,
                    range,
                    false,
                    Err(reason),
                );
            }
            Item::Macro(m) if m.ident.is_none() => {
                let name = original[m.mac.path.span().byte_range()].to_owned();
                let reason = "functions generated by a macro cannot be listed".to_owned();
                add(format!("{name}!"), line, range, false, Err(reason));
            }
            _ => {}
        }
    }
    let mut names = HashSet::new();
    for function in &mut functions {
        if !names.insert(function.name.clone()) {
            function.plan = Err("another function has the same name".into());
        }
    }
    let items = file
        .items
        .iter()
        .map(|item| item.span().byte_range())
        .collect();
    let names = nodes
        .into_iter()
        .map(|node| node.map_or_else(Vec::new, |node| node.names))
        .collect();
    Ok(File {
        text,
        items,
        names,
        functions,
        types,
        offset,
        scan,
    })
}
