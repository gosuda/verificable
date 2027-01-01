//! Decide, per function, whether it belongs to the proof language, how it
//! can be tested and what the test program must contain. Everything that
//! cannot be tested is reported with a reason. Nothing is skipped silently.
use super::{
    Class,
    asynchronous::{self, Overlap},
    contract::{self, Contracts},
    generation, generic,
    listing::{self, GENERATED, Generators, MODULE, Search},
    mentions::{self, Import, Mentions},
    names,
    types::{self, Param, Pass, Types},
};
use crate::Error;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
};
use syn::{
    Attribute, FnArg, ImplItem, Item, Pat, ReturnType, Signature,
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
    /// The text of whatever else in the file decides what the contract means.
    pub uses: Vec<String>,
    pub plan: Result<Plan, String>,
}

pub(super) struct Plan {
    /// Concrete type and const names visible to the contract.
    pub bindings: String,
    pub classes: Vec<Class>,
    pub params: Vec<Param>,
    pub owner: Option<String>,
    pub contracts: Contracts,
    pub generation: Option<generation::Plan>,
    pub unsafe_call: bool,
    /// Reaches a destructor of this file, which must work for every input.
    /// `requires` could reject a value that it does not work for.
    pub destructor: bool,
    /// Set for an `async fn`, and for others that use a replaced type.
    pub overlap: Option<Overlap>,
    /// A path in the subject depends on the package bound to `tokio`.
    pub uses_tokio: bool,
    /// Limits of the result that a reader must know.
    pub notes: Vec<String>,
    /// Top-level items this function needs, including its own, and which of
    /// their parts.
    pub kept: BTreeMap<usize, BTreeSet<usize>>,
}

impl Plan {
    pub fn real_tokio(&self) -> bool {
        self.overlap
            .as_ref()
            .is_some_and(|overlap| overlap.real_tokio)
    }
}

/// A concrete call may hide synchronization behind a type parameter. Never
/// report schedule coverage for a monomorphization we have not modeled.
pub(super) fn requires_real_tokio(
    items: &[Item],
    reached: &BTreeMap<usize, BTreeSet<usize>>,
) -> bool {
    reached.keys().any(|&i| {
        let Item::Fn(f) = &items[i] else { return false };
        let generics = &f.sig.generics;
        generics.type_params().next().is_some() || generics.const_params().next().is_some()
    })
}

pub(super) struct File {
    /// The source without contracts, at unchanged byte and line positions.
    pub text: String,
    pub items: Vec<Range<usize>>,
    /// The parts of each item that only stay if something needs them.
    pub parts: Vec<Vec<Piece>>,
    /// The struct or enum that each item declares.
    pub declares: Vec<Option<String>>,
    pub functions: Vec<Function>,
    pub types: Types,
    /// The byte order mark that syn leaves out of its positions.
    pub offset: usize,
    /// What the proof commands accept.
    pub scan: crate::CallGraph,
}

pub(super) enum Piece {
    Method(Range<usize>),
    /// Replaces the `use` that it comes from.
    Import(String),
}

/// A method of an inherent impl or one name of a `use`.
struct Part {
    name: String,
    /// Where a method stands. A `use` is written again with the names that
    /// are needed.
    range: Range<usize>,
    code: Mentions,
    import: Option<Import>,
    outward: Outward,
}

/// What code inside a function can change outside it. It can implement a
/// trait such as Drop for a type of the file.
#[derive(Default)]
struct Outward {
    types: HashSet<String>,
    /// It can be any type.
    always: bool,
}

/// One top-level item and what it takes to keep it in the test program.
struct Node {
    names: HashSet<String>,
    /// It can change code that does not name it.
    always: bool,
    /// Everything outside the parts.
    frame: Mentions,
    parts: Vec<Part>,
    foreign: bool,
    /// A `use`, which only stays for its parts.
    list: bool,
}

struct Reader<'a> {
    text: &'a str,
    types: &'a Types,
    generators: &'a Generators,
    /// The functions that each trait or module declares.
    functions: &'a HashMap<String, HashSet<String>>,
}

impl Reader<'_> {
    fn outward(&self, search: &Search<'_>, code: &Mentions) -> Outward {
        let mut types = HashSet::new();
        for ty in &search.impls {
            for name in Mentions::new(ty.parse().unwrap_or_default()).names {
                types.extend(self.types.meanings(&name));
            }
        }
        let hidden = !code.declared.is_empty() && code.names.contains("impl");
        Outward {
            types,
            always: search.generated || hidden,
        }
    }

    fn node(&self, item: &Item) -> Node {
        let whole = item.span().byte_range();
        let mut names = HashSet::new();
        let mut parts = Vec::new();
        let (mut always, mut foreign, mut list) = (false, false, false);
        match item {
            Item::Impl(block) => {
                let range = block.self_ty.span().byte_range();
                for name in read(self.text, range, &[]).names {
                    names.extend(self.types.meanings(&name));
                }
                if let Some((path, _)) = &block.trait_ {
                    // `impl PartialEq<Local> for String`
                    for segment in &path.segments {
                        let range = segment.arguments.span().byte_range();
                        names.extend(read(self.text, range, &[]).names);
                    }
                    // For another type, only a method call can lead here.
                    if names.is_disjoint(&self.types.declared) {
                        let root = &path.segments[0].ident.to_string();
                        names.extend(self.functions.get(root).into_iter().flatten().cloned());
                    }
                    // `<Type as Trait>::Name` can stand for any type.
                    always = matches!(&*block.self_ty, syn::Type::Path(p) if p.qself.is_some());
                } else {
                    for member in &block.items {
                        if let ImplItem::Fn(f) = member {
                            let range = f.span().byte_range();
                            let code = read(self.text, range.clone(), &[]);
                            let mut search = Search::new(self.generators, "", false);
                            visit::visit_impl_item_fn(&mut search, f);
                            let outward = self.outward(&search, &code);
                            names.extend(outward.types.iter().cloned());
                            always |= outward.always;
                            parts.push(Part {
                                name: f.sig.ident.to_string(),
                                code,
                                range,
                                import: None,
                                outward,
                            });
                        }
                    }
                }
            }
            Item::Use(u) => {
                list = true;
                let mut found = Vec::new();
                mentions::imports(&u.tree, &[], &mut found);
                for import in found {
                    let mut code = Mentions::default();
                    code.names.extend(import.path.iter().cloned());
                    parts.push(Part {
                        name: import.name.clone().unwrap_or_default(),
                        range: whole.clone(),
                        code,
                        import: Some(import),
                        outward: Outward::default(),
                    });
                }
            }
            Item::Macro(m) => match &m.ident {
                Some(id) => drop(names.insert(id.to_string())),
                None => {
                    let code = read(self.text, whole.clone(), &[]);
                    always = !m
                        .mac
                        .path
                        .segments
                        .iter()
                        .any(|s| s.ident == "thread_local");
                    names.extend(code.statics.into_iter().map(|(name, _)| name));
                }
            },
            Item::ForeignMod(m) => {
                foreign = true;
                for member in &m.items {
                    match member {
                        syn::ForeignItem::Fn(f) => names.insert(f.sig.ident.to_string()),
                        syn::ForeignItem::Static(s) => names.insert(s.ident.to_string()),
                        syn::ForeignItem::Type(t) => names.insert(t.ident.to_string()),
                        _ => {
                            always = true;
                            false
                        }
                    };
                }
            }
            Item::Const(syn::ItemConst { ident, .. })
            | Item::Enum(syn::ItemEnum { ident, .. })
            | Item::Fn(syn::ItemFn {
                sig: Signature { ident, .. },
                ..
            })
            | Item::Mod(syn::ItemMod { ident, .. })
            | Item::Static(syn::ItemStatic { ident, .. })
            | Item::Struct(syn::ItemStruct { ident, .. })
            | Item::Trait(syn::ItemTrait { ident, .. })
            | Item::Type(syn::ItemType { ident, .. })
            | Item::Union(syn::ItemUnion { ident, .. }) => {
                // Many constants without a use share the name `_`.
                if ident != "_" {
                    names.insert(ident.to_string());
                }
            }
            // `extern crate` and anything that syn does not know.
            _ => always = true,
        }
        let holes: Vec<_> = match list {
            true => vec![match item {
                Item::Use(u) => u.tree.span().byte_range(),
                _ => whole.clone(),
            }],
            false => parts.iter().map(|part| part.range.clone()).collect(),
        };
        let mut frame = read(self.text, whole, &holes);
        if matches!(item, Item::Verbatim(_) | Item::TraitAlias(_)) {
            frame.unknown = Some("depends on syntax that this version cannot read".into());
        }
        if list {
            frame.imports.clear();
            frame.unknown = None;
        }
        let search = Search::new(self.generators, "", false);
        let outward = match item {
            Item::Use(_) | Item::Macro(_) => Outward::default(),
            // The methods of a plain impl are parts.
            Item::Impl(block) if block.trait_.is_none() => {
                let mut rest = block.clone();
                rest.items
                    .retain(|member| !matches!(member, ImplItem::Fn(_)));
                self.outward(&search.below(&Item::Impl(rest)), &frame)
            }
            _ => self.outward(&search.below(item), &frame),
        };
        names.extend(outward.types);
        always |= outward.always
            && (!matches!(item, Item::Mod(_))
                || ["super", "crate"].iter().any(|r| frame.roots.contains(*r)));
        always |=
            matches!(item, Item::Mod(m) if m.attrs.iter().any(|a| a.path().is_ident("macro_use")));
        Node {
            names,
            always,
            frame,
            parts,
            foreign,
            list,
        }
    }
}

/// The parts of the file that one function needs.
struct Reached {
    /// Items and the parts of them that stay.
    kept: BTreeMap<usize, BTreeSet<usize>>,
    /// Everything that the kept code says.
    code: Mentions,
    imports: Vec<Import>,
    foreign: bool,
}

impl Reached {
    fn keep(&mut self, node: &Node, item: usize, part: Option<usize>) {
        let kept = self.kept.entry(item).or_insert_with(|| {
            self.code.join(&node.frame);
            self.foreign |= node.foreign;
            BTreeSet::new()
        });
        if let Some(index) = part
            && kept.insert(index)
        {
            self.code.join(&node.parts[index].code);
            self.imports.extend(node.parts[index].import.clone());
        }
    }
}

struct Site<'a> {
    call: Option<&'a generic::Call>,
    item: usize,
    /// The position among the parts of an impl.
    part: Option<usize>,
    owner: Option<String>,
    attrs: &'a [Attribute],
    sig: &'a Signature,
}

struct Analysis<'a> {
    /// Differential testing checks repeats on each side in the same process.
    behavior: bool,
    calls: &'a generic::Calls,
    original: &'a str,
    /// The original text without contracts.
    text: &'a str,
    items: &'a [Item],
    nodes: &'a [Option<Node>],
    types: &'a Types,
    /// Macros that the file declares at the top level.
    macros: &'a HashSet<String>,
    functions: &'a HashMap<String, HashSet<String>>,
}

impl Analysis<'_> {
    /// Whatever the function and its contract name, whatever that names, and
    /// the impls of every type among it.
    fn reach(&self, site: Option<&Site<'_>>, contract: &Mentions) -> Reached {
        let mut reached = Reached {
            kept: BTreeMap::new(),
            code: contract.clone(),
            imports: Vec::new(),
            foreign: false,
        };
        let nodes = || {
            let all = self.nodes.iter().enumerate();
            all.filter_map(|(i, node)| Some((i, node.as_ref()?)))
        };
        if let Some(site) = site
            && let Some(own) = &self.nodes[site.item]
        {
            reached.keep(own, site.item, site.part);
        }
        loop {
            let before = (reached.kept.len(), reached.code.names.len());
            for (i, node) in nodes() {
                let wanted = &reached.code.names;
                if !node.list && (node.always || !node.names.is_disjoint(wanted)) {
                    reached.keep(node, i, None);
                }
                if !node.list && !reached.kept.contains_key(&i) {
                    continue;
                }
                for (j, part) in node.parts.iter().enumerate() {
                    let wanted = &reached.code.names;
                    let needed = match &part.import {
                        Some(import) => match &import.name {
                            None => true,
                            // A trait is used through its methods.
                            Some(name) => {
                                name != "_" && wanted.contains(name)
                                    || import
                                        .path
                                        .iter()
                                        .find(|name| *name != "self")
                                        .and_then(|root| self.functions.get(root))
                                        .is_some_and(|all| !all.is_disjoint(wanted))
                            }
                        },
                        None => {
                            wanted.contains(&part.name)
                                || part.outward.always
                                || !part.outward.types.is_disjoint(wanted)
                        }
                    };
                    if needed {
                        reached.keep(node, i, Some(j));
                    }
                }
            }
            if before == (reached.kept.len(), reached.code.names.len()) {
                return reached;
            }
        }
    }

    /// Keep other imports from std in the program, because they can be
    /// traits. They need no check, because nothing names them.
    fn keep_traits(&self, reached: &mut Reached, tasks: bool) {
        for (i, node) in self.nodes.iter().enumerate() {
            let lists = node
                .iter()
                .filter(|n| n.list && !n.frame.traits.conditional);
            let parts = lists.flat_map(|n| &n.parts);
            for (j, part) in parts.enumerate() {
                let root =
                    |import: &Import| matches!(import.path[0].as_str(), "std" | "core" | "alloc");
                if let Some(import) = &part.import
                    && root(import)
                    && names::harmless(import, &self.types.imports, tasks)
                {
                    reached.kept.entry(i).or_default().insert(j);
                }
            }
        }
    }

    /// Everything in the file that decides what the contract means, without
    /// the function itself.
    fn uses(&self, site: &Site<'_>) -> Vec<String> {
        let Ok(contracts) = contract::parse(site.attrs, self.original) else {
            return Vec::new();
        };
        let mut code = contracts.mentions();
        if code.names.is_empty() {
            return Vec::new();
        }
        // `self.total()` does not name the type that has the method.
        let sig = site.sig.span().byte_range();
        code.names.extend(read(self.text, sig, &[]).names);
        if let Some(call) = site.call {
            code.join(&Mentions::new(call.name.parse().unwrap_or_default()));
        }
        code.names.extend(site.owner.clone());
        let mut uses = Vec::new();
        for (i, kept) in self.reach(None, &code).kept {
            let node = self.nodes[i].iter().flat_map(|node| &node.parts);
            let parts: Vec<_> = node.enumerate().filter(|(j, _)| kept.contains(j)).collect();
            let mut add = |range: Range<usize>| uses.push(self.original[range].to_owned());
            let own = |part| i == site.item && part == site.part;
            match &self.items[i] {
                Item::Use(_) => {
                    let imports = parts.iter().filter_map(|(_, part)| part.import.as_ref());
                    uses.extend(imports.map(Import::declaration));
                }
                Item::Impl(block) if block.trait_.is_none() => {
                    let brace = block.brace_token.span.open().byte_range();
                    add(self.items[i].span().byte_range().start..brace.end);
                    for member in &block.items {
                        if !matches!(member, ImplItem::Fn(_)) {
                            add(member.span().byte_range());
                        }
                    }
                    for (j, part) in parts {
                        if !own(Some(j)) {
                            add(part.range.clone());
                        }
                    }
                }
                item if !own(None) => add(item.span().byte_range()),
                _ => {}
            }
        }
        uses
    }

    fn plan(&self, site: &Site<'_>) -> Result<Plan, String> {
        let sig = site.sig;
        if sig.variadic.is_some() {
            return Err("variadic functions have no input generator".into());
        }
        let bindings = generic::Bindings::new(sig, site.call, self.types)?;
        let advise = |reason| match sig.asyncness {
            Some(_) => asynchronous::advise(reason),
            None => reason,
        };
        let contracts = contract::parse(site.attrs, self.original).map_err(advise)?;
        // Contracts run too, so what they reach needs the same tests.
        let mut own = contracts.mentions();
        if let Some(call) = site.call {
            own.join(&Mentions::new(call.name.parse().unwrap_or_default()));
        }
        let mut reached = self.reach(Some(site), &own);
        if let Some(node) = &self.nodes[site.item] {
            own.join(site.part.map_or(&node.frame, |part| &node.parts[part].code));
        }
        let asynchronous = sig.asyncness.is_some();
        // All async harnesses restrict what the subject can import.
        let tasks = asynchronous || reached.code.names.contains("tokio");
        if reached.foreign {
            return Err(advise("depends on a function from another language".into()));
        }
        let code = &reached.code;
        let uses_tokio = code.roots.contains("tokio")
            || reached
                .imports
                .iter()
                .any(|import| import.path.first().is_some_and(|name| name == "tokio"));
        let real_tokio = names::refuse(
            code,
            &reached.imports,
            self.macros,
            self.types,
            tasks,
            self.behavior,
        )
        .map_err(advise)?;
        if !asynchronous && let Some(operation) = &real_tokio {
            return Err(format!("{operation} requires an async fn for Tokio PBT"));
        }
        let real_tokio = real_tokio.or_else(|| {
            (asynchronous && requires_real_tokio(self.items, &reached.kept))
                .then(|| "a concrete generic call".into())
        });

        // A bare variable named data cannot refer to `mod data;`. Keep
        // the declaration for paths, imports and possible macro references.
        // The same rule applies when replaying a project failure by file.
        reached.kept.retain(|&i, _| {
            let Item::Mod(module) = &self.items[i] else {
                return true;
            };
            if module.content.is_some()
                || module
                    .attrs
                    .iter()
                    .any(|attr| !listing::builtin(&attr.meta))
                || self.nodes[i].as_ref().is_some_and(|n| n.always)
            {
                return true;
            }
            let ident = module.ident.to_string();
            let name = ident.trim_start_matches("r#");
            let mentions = |path: &[String]| path.iter().any(|part| part == name);
            !code.declared.is_empty()
                || code.loose.contains(name)
                || code.paths.iter().any(|path| mentions(path))
                || code
                    .imports
                    .iter()
                    .chain(&reached.imports)
                    .any(|i| mentions(&i.path))
        });

        let mut params = Vec::new();
        for arg in &sig.inputs {
            params.push(match arg {
                FnArg::Receiver(receiver) => {
                    let owner = site.owner.as_deref().ok_or("a receiver needs an owner")?;
                    self.types.receiver(receiver, owner).map_err(advise)?
                }
                FnArg::Typed(arg) => match &*arg.pat {
                    Pat::Ident(id) if id.by_ref.is_none() && id.subpat.is_none() => {
                        let name = id.ident.to_string();
                        let owner = site.owner.as_deref();
                        let input = bindings.input(&arg.ty)?;
                        let ty = input.as_ref().unwrap_or(&arg.ty);
                        let mut param = self.types.param(&name, ty, owner).map_err(advise)?;
                        if asynchronous && param.counted {
                            param.pass = Pass::Counted;
                        }
                        param
                    }
                    _ => return Err(advise("arguments need a plain name".into())),
                },
            });
        }
        if let ReturnType::Type(_, ty) = &sig.output {
            if types::opaque(ty) {
                return Err(advise(
                    "a contract cannot use an `impl Trait` result".into(),
                ));
            }
            if params.iter().any(Param::mutable) && types::borrows(ty) {
                return Err(advise(
                    "the result may borrow from a mutable argument".into(),
                ));
            }
        }
        contracts.comparable(&params).map_err(advise)?;
        let generation = if let Some(condition) = &contracts.requires {
            let args: Vec<_> = params
                .iter()
                .map(|p| (p.name.as_str(), self.types.kind(p)))
                .collect();
            let expr = syn::parse2(condition.clone()).map_err(|e| format!("requires: {e}"))?;
            // A local type or import can give `u128::from` or `u64::MAX`
            // an entirely different meaning.
            let shadowed: Vec<_> = self
                .types
                .declared
                .iter()
                .chain(self.types.imports.keys())
                .map(String::as_str)
                .filter(|name| generation::Kind::integer(name).is_some())
                .collect();
            Some(if shadowed.is_empty() {
                generation::analyze(&expr, &args)
            } else {
                generation::analyze_in(&expr, &args, &shadowed)
            })
        } else {
            None
        };

        let unsafe_call = matches!(sig.safety, syn::Safety::Unsafe(_));
        let mut classes = Vec::new();
        if code.traits.loops {
            classes.push(Class::Loop);
        }
        if code.traits.unsafety || unsafe_call {
            classes.push(Class::Unsafe);
        }
        let mut overlap = tasks.then(Overlap::default);
        if asynchronous {
            classes.push(Class::Async);
            overlap = Some(match &real_tokio {
                Some(operation) => Overlap::tokio(operation, contracts.invariant.is_some()),
                None => Overlap::new(code, self.macros, self.types, &params, &contracts, &own),
            });
        } else if code.traits.futures || code.traits.awaits {
            return Err("a synchronous function that runs futures cannot be tested, because their order cannot be controlled".into());
        } else if contracts.invariant.is_some() {
            return Err("cancel_invariant only applies to an async function".into());
        }
        if classes.is_empty() {
            classes.push(Class::Other);
        }
        let mut notes = Vec::new();
        if site.call.is_some() {
            notes.push("coverage is limited to this concrete instantiation".into());
        }
        let mut note = |applies: bool, text: &str| notes.extend(applies.then(|| text.to_owned()));
        note(
            contracts.ensures.is_some() && !contracts.checks_result(&params),
            "ensures uses neither the result nor an argument, so it checks nothing",
        );
        let threads = |p: &Param| {
            let shared = p.pass == Pass::Shared || self.types.shares(&p.storage);
            shared && self.types.synchronized(&p.storage)
        };
        note(
            !asynchronous && params.iter().any(threads),
            "only one call of a synchronous function runs at a time, so races between threads were not tested",
        );
        // Miri also makes it fail for no reason.
        note(
            real_tokio.is_none()
                && code.called.contains("compare_exchange_weak")
                && !classes.contains(&Class::Unsafe),
            "compare_exchange_weak only failed when the value differed",
        );
        note(
            tasks
                && real_tokio.is_none()
                && code.names.contains("Condvar")
                && code.called.contains("wait"),
            "Condvar::wait only returned after a notification",
        );
        notes.extend(overlap.iter().flat_map(|overlap| overlap.notes.clone()));
        let destructor =
            (contracts.requires.is_none() || real_tokio.is_some()) && code.names.contains("Drop");
        self.keep_traits(&mut reached, tasks);
        Ok(Plan {
            bindings: bindings.declarations,
            classes,
            params,
            owner: site.owner.clone(),
            contracts,
            generation,
            unsafe_call,
            destructor,
            overlap,
            uses_tokio,
            notes,
            kept: reached.kept,
        })
    }
}

/// Read a range of the file without the `holes` in it.
fn read(text: &str, range: Range<usize>, holes: &[Range<usize>]) -> Mentions {
    let mut bytes = text.as_bytes()[range.clone()].to_vec();
    for hole in holes {
        blank(&mut bytes, hole.start - range.start..hole.end - range.start);
    }
    match String::from_utf8(bytes).map(|text| text.parse()) {
        Ok(Ok(tokens)) => Mentions::new(tokens),
        // The whole file already parsed, so this is not expected.
        _ => Mentions {
            unknown: Some("depends on code that this version cannot read".into()),
            ..Mentions::default()
        },
    }
}

/// Attributes that the test program must not have.
#[derive(Default)]
struct Removable(Vec<Range<usize>>);

impl<'ast> Visit<'ast> for Removable {
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        // A lint that ends the build could fire because the program only
        // holds a part of the file. The program decides about unsafe code,
        // and two copies of an exported macro would collide.
        let lint = |names: &[&str]| names.iter().any(|name| attr.path().is_ident(name));
        let about_unsafe = || match &attr.meta {
            syn::Meta::List(list) => {
                let names = Mentions::new(list.tokens.clone()).names;
                names.contains("unsafe_code")
            }
            _ => false,
        };
        if contract::removable(attr)
            || lint(&["deny", "forbid", "macro_export"])
            || lint(&["allow", "expect", "warn"]) && about_unsafe()
        {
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

/// Everything in the file that is or can hold a function.
struct Listing<'a> {
    original: &'a str,
    offset: usize,
    scan: &'a crate::Scan,
    functions: Vec<Function>,
}

impl Listing<'_> {
    fn add(
        &mut self,
        name: String,
        span: proc_macro2::Span,
        callable: bool,
        (plan, uses): (Result<Plan, String>, Vec<String>),
    ) {
        let (line, range) = (span.start().line, span.byte_range());
        let start = range.start + self.offset;
        let outside_proof = if self.scan.targets.iter().any(|t| t.start == start) {
            None
        } else {
            let excluded = self.scan.excluded.iter();
            let reason = excluded
                .clone()
                .find(|e| e.line == line && (e.name == name || e.kind == "impl"))
                .map_or("outside the proof language", |e| e.reason.as_str());
            Some(reason.to_owned())
        };
        self.functions.push(Function {
            name,
            line,
            range: start..range.end + self.offset,
            outside_proof,
            callable,
            uses,
            plan,
        });
    }

    fn refuse(&mut self, name: String, span: proc_macro2::Span, reason: &str) {
        self.add(name, span, false, (Err(reason.to_owned()), Vec::new()));
    }

    /// Every entry of its own that `search` found, below the name `at`.
    fn hidden(&mut self, search: Search<'_>, at: Option<&str>) {
        match at {
            // One entry for the whole constant says enough.
            Some(name) => {
                if let Some(first) = search.found.first() {
                    self.refuse(name.to_owned(), first.span, first.reason);
                }
            }
            None => {
                for hidden in search.found {
                    self.refuse(hidden.name, hidden.span, hidden.reason);
                }
            }
        }
    }

    /// One target. Hidden functions are listed once per definition.
    fn function(
        &mut self,
        name: String,
        span: proc_macro2::Span,
        mut plan: Result<Plan, String>,
        uses: Vec<String>,
        nested_contract: bool,
    ) {
        if let Ok(plan) = &mut plan
            && nested_contract
        {
            plan.notes
                .push("the contract of a function inside it was not checked".into());
        }
        self.add(name, span, true, (plan, uses));
    }

    fn item(&mut self, index: usize, item: &Item, analysis: &Analysis<'_>, makes: &Generators) {
        let span = item.span();
        let inside = |path: &str| Search::new(makes, path, path.is_empty()).below(item);
        let (kind, ident) = match item {
            Item::Fn(f) => {
                let name = f.sig.ident.to_string();
                let search = inside(&name);
                let calls = analysis.calls.get(&name);
                let instances = calls.into_iter().flatten().map(Some);
                for call in instances.chain(calls.is_none().then_some(None)) {
                    let site = Site {
                        call,
                        item: index,
                        part: None,
                        owner: None,
                        attrs: &f.attrs,
                        sig: &f.sig,
                    };
                    self.function(
                        call.map_or(&name, |c| &c.name).clone(),
                        span,
                        analysis.plan(&site),
                        analysis.uses(&site),
                        search.contract,
                    );
                }
                return self.hidden(search, None);
            }
            Item::Impl(block) => return self.methods(index, block, analysis, makes),
            Item::Mod(m) => {
                return self.refuse(format!("mod {}", m.ident), span, MODULE);
            }
            Item::Macro(m) if m.ident.is_none() => {
                return self.refuse(listing::called(&m.mac), span, GENERATED);
            }
            // A macro only holds functions where it is called, and the
            // functions of a foreign block are not in this file.
            Item::Macro(_) | Item::ForeignMod(_) | Item::Use(_) | Item::ExternCrate(_) => return,
            Item::Trait(t) => {
                if let Some(reason) = listing::default_methods(t) {
                    return self.refuse(format!("trait {}", t.ident), span, reason);
                }
                ("trait", &t.ident)
            }
            Item::Const(i) => ("const", &i.ident),
            Item::Enum(i) => ("enum", &i.ident),
            Item::Static(i) => ("static", &i.ident),
            Item::Struct(i) => ("struct", &i.ident),
            Item::Type(i) => ("type", &i.ident),
            Item::Union(i) => ("union", &i.ident),
            _ => {
                let reason = "this version cannot read this syntax, which can hold functions";
                return self.refuse("item".into(), span, reason);
            }
        };
        let name = format!("{kind} {ident}");
        // `const _: () = { impl ... };` is a place, not a value.
        self.hidden(inside(""), (ident != "_").then_some(&name));
        if !listing::attributes(item)
            .iter()
            .all(|a| listing::builtin(&a.meta))
        {
            let reason = "an attribute macro or a derive can add functions that cannot be listed";
            self.refuse(name, span, reason);
        }
    }

    fn methods(
        &mut self,
        index: usize,
        block: &syn::ItemImpl,
        analysis: &Analysis<'_>,
        makes: &Generators,
    ) {
        let owner = match &*block.self_ty {
            syn::Type::Path(p) if p.qself.is_none() => p.path.get_ident(),
            _ => None,
        };
        let shown = owner.map_or_else(
            || self.original[block.self_ty.span().byte_range()].to_owned(),
            ToString::to_string,
        );
        let mut header = block.clone();
        header.items.clear();
        let search = Search::new(makes, "", true).below(&Item::Impl(header));
        self.hidden(search, Some(&format!("impl {shown}")));
        let mut parts = 0..;
        for member in &block.items {
            let span = member.span();
            let f = match member {
                ImplItem::Fn(f) => f,
                ImplItem::Const(syn::ImplItemConst { ident, .. })
                | ImplItem::Type(syn::ImplItemType { ident, .. }) => {
                    let mut search = Search::new(makes, "", true);
                    search.visit_impl_item(member);
                    self.hidden(search, Some(&format!("{shown}::{ident}")));
                    continue;
                }
                ImplItem::Macro(m) => {
                    let name = format!("{shown}::{}", listing::called(&m.mac));
                    self.refuse(name, span, GENERATED);
                    continue;
                }
                _ => {
                    let reason = "this version cannot read this syntax, which can hold functions";
                    self.refuse(format!("{shown}::item"), span, reason);
                    continue;
                }
            };
            let part = parts.next();
            let site = Site {
                call: None,
                item: index,
                part,
                owner: Some(shown.clone()),
                attrs: &f.attrs,
                sig: &f.sig,
            };
            let plan = if block.trait_.is_some() {
                Err("trait implementations are not selected. Test the function they call".into())
            } else if owner.is_none() || !block.generics.params.is_empty() {
                Err("methods need a plain type from this file".into())
            } else if !block
                .attrs
                .iter()
                .all(|a| contract::removable(a) || a.path().is_ident("doc"))
            {
                Err("its impl block has an unsupported attribute".into())
            } else {
                analysis.plan(&site)
            };
            let name = format!("{shown}::{}", f.sig.ident);
            let mut search = Search::new(makes, &name, false);
            visit::visit_impl_item_fn(&mut search, f);
            self.function(name, span, plan, analysis.uses(&site), search.contract);
            self.hidden(search, None);
        }
    }
}

/// Every function in the file, in source order.
pub(super) fn analyze(source: &str) -> Result<File, Error> {
    selected(source, &generic::Selection::File)
}

pub(super) fn selected(source: &str, selection: &generic::Selection<'_>) -> Result<File, Error> {
    let scan = crate::scan_with_calls(source, None)?;
    with_scan(source, selection, scan, false)
}

pub(super) fn behavior(source: &str, selection: &generic::Selection<'_>) -> Result<File, Error> {
    let scan = crate::scan_with_calls(source, None)?;
    with_scan(source, selection, scan, true)
}

/// Keep the scalar call inventory limited to the requested root and its helpers.
pub(super) fn for_calls(source: &str, root: &str) -> Result<File, Error> {
    let scan = crate::scan_with_calls(source, Some(root))?;
    with_scan(source, &generic::Selection::Named(root), scan, false)
}

fn with_scan(
    source: &str,
    selection: &generic::Selection<'_>,
    scan: crate::CallGraph,
    behavior: bool,
) -> Result<File, Error> {
    let original = source.strip_prefix('\u{feff}').unwrap_or(source);
    let offset = source.len() - original.len();
    let file = syn::parse_file(original)?;
    let calls = if behavior {
        selection.behavior_calls(&file.items)?
    } else {
        selection.calls(&file.items)?
    };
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
    let mut macros = Vec::new();
    let mut functions = HashMap::new();
    for item in &file.items {
        let code = || read(&text, item.span().byte_range(), &[]);
        match item {
            Item::Macro(syn::ItemMacro {
                ident: Some(ident), ..
            }) => macros.push((ident.to_string(), code())),
            Item::Trait(syn::ItemTrait { ident, .. }) | Item::Mod(syn::ItemMod { ident, .. }) => {
                functions.insert(ident.to_string(), code().functions);
            }
            _ => {}
        }
    }
    let makes = Generators::new(&macros);
    let macros = macros.into_iter().map(|(name, _)| name).collect();
    let reader = Reader {
        text: &text,
        types: &types,
        generators: &makes,
        functions: &functions,
    };
    let nodes: Vec<_> = file
        .items
        .iter()
        .map(|item| (!crate::input::test_module(item)).then(|| reader.node(item)))
        .collect();
    let analysis = Analysis {
        behavior,
        calls: &calls,
        original,
        text: &text,
        items: &file.items,
        nodes: &nodes,
        types: &types,
        macros: &macros,
        functions: &functions,
    };
    let mut listing = Listing {
        original,
        offset,
        scan: &scan,
        functions: Vec::new(),
    };
    for (i, item) in file.items.iter().enumerate() {
        if !crate::input::test_module(item) {
            listing.item(i, item, &analysis, &makes);
        }
    }
    let mut functions = listing.functions;
    let mut names = HashSet::new();
    for function in functions.iter_mut().filter(|f| f.callable) {
        if !names.insert(function.name.clone()) {
            function.plan = Err("another function has the same name".into());
        }
    }
    let items = file.items.iter().map(|item| item.span().byte_range());
    let items = items.collect();
    let parts = nodes
        .into_iter()
        .map(|node| {
            let parts = node.map_or_else(Vec::new, |node| node.parts);
            let piece = |part: Part| match part.import {
                Some(import) => Piece::Import(import.declaration()),
                None => Piece::Method(part.range),
            };
            parts.into_iter().map(piece).collect()
        })
        .collect();
    let declares = file.items.iter().map(|item| match item {
        Item::Struct(syn::ItemStruct { ident, .. }) | Item::Enum(syn::ItemEnum { ident, .. }) => {
            Some(ident.to_string())
        }
        _ => None,
    });
    let declares = declares.collect();
    Ok(File {
        text,
        items,
        parts,
        declares,
        functions,
        types,
        offset,
        scan,
    })
}
