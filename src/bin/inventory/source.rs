//! Walk declarations from exactly one Cargo root. File membership alone
//! is insufficient: the same file can be mounted at several module paths.
mod macros;
mod nested;
mod projection;
use super::{build::Build, cfg::Gate, fingerprint::hex, proof::Plan};
use projection::Projection;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};
use syn::{Attribute, Item, ext::IdentExt, spanned::Spanned};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Compiled,
    Excluded,
    Unresolved,
}

impl State {
    fn under(self, gate: &Gate) -> Self {
        if self == Self::Excluded || gate.excluded {
            Self::Excluded
        } else if gate.unknown {
            Self::Unresolved
        } else {
            self
        }
    }
}

#[derive(Serialize)]
pub(super) struct Row {
    pub name: String,
    pub kind: &'static str,
    pub file: String,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub compilation: State,
    pub status: &'static str,
    pub reason: Option<String>,
    pub selected: bool,
    pub proved: bool,
    pub mode: Option<String>,
    pub header_sha256: Option<String>,
    pub requires: Option<bool>,
    pub precondition: Option<Value>,
    pub proof: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_goals: Option<crate::output::goals::OpenGoals>,
}

#[derive(Serialize)]
pub(super) struct Module {
    pub name: String,
    pub file: Option<String>,
    pub compilation: State,
}

#[derive(Serialize)]
pub(super) struct Gap {
    pub name: String,
    pub reason: &'static str,
}

#[derive(Default)]
pub(super) struct Inventory {
    pub sources: BTreeMap<String, String>,
    pub items: Vec<Row>,
    pub modules: Vec<Module>,
    pub unresolved: Vec<Gap>,
    pub plans: Vec<Plan>,
}

struct Walk<'a> {
    build: &'a mut Build,
    inventory: Inventory,
    visiting: BTreeSet<PathBuf>,
    used: BTreeSet<PathBuf>,
    macros: macros::Macros,
    budget: usize,
}

pub(super) fn discover(build: &mut Build) -> Inventory {
    let root = build.snapshot.root.join(&build.context.settings.root);
    let mut walk = Walk {
        macros: macros::Macros::new(&build.shadowed_crates),
        build,
        inventory: Inventory::default(),
        visiting: BTreeSet::new(),
        used: BTreeSet::new(),
        budget: 32 * 1024 * 1024,
    };
    walk.file("", Some(root), State::Compiled, false);
    for path in walk.build.files.difference(&walk.used) {
        if path.extension().is_some_and(|e| e == "rs") {
            let name = walk
                .build
                .snapshot
                .relative(path)
                .unwrap_or_else(|| "<generated or external Rust>".into());
            walk.inventory.unresolved.push(Gap {
                name,
                reason: "rustc input not associated with a source module",
            });
        }
    }
    walk.macros.finish(&mut walk.inventory.unresolved);
    walk.inventory
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}::{name}")
    }
}

struct File<'a> {
    name: String,
    text: &'a str,
    offset: usize,
}

// With mod child; in foo.rs the default is foo/child.rs, but an
// explicit #[path] there starts next to foo.rs. Inline modules and
// #[path] files reset the pair of directories.
struct Directory {
    explicit: PathBuf,
    default: PathBuf,
}

impl Directory {
    fn child(&self, name: &str, gate: &Gate) -> Option<PathBuf> {
        if let Some(path) = &gate.path {
            return Some(self.explicit.join(path));
        }
        let flat = self.default.join(format!("{name}.rs"));
        let nested = self.default.join(name).join("mod.rs");
        match (flat.is_file(), nested.is_file()) {
            (true, false) => Some(flat),
            (false, true) => Some(nested),
            _ => None,
        }
    }
}

struct Scope {
    name: String,
    state: State,
    dir: Directory,
}

fn attrs(item: &Item) -> Option<&[Attribute]> {
    Some(match item {
        Item::Fn(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Const(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        _ => return None,
    })
}

fn path_name(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.unraw().to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn owner(block: &syn::ItemImpl) -> String {
    let ty = match &*block.self_ty {
        syn::Type::Path(p) if p.qself.is_none() => path_name(&p.path),
        _ => "<unsupported>".into(),
    };
    match &block.trait_ {
        Some((tr, _)) => format!("<{ty} as {}>", path_name(tr)),
        None => ty,
    }
}

impl Walk<'_> {
    fn gap(&mut self, name: &str, reason: &'static str) {
        self.inventory.unresolved.push(Gap {
            name: if name.is_empty() { "crate" } else { name }.into(),
            reason,
        });
    }

    fn module(&mut self, prefix: &str, file: Option<String>, state: State) {
        self.inventory.modules.push(Module {
            name: if prefix.is_empty() {
                "crate".into()
            } else {
                prefix.into()
            },
            file,
            compilation: state,
        });
    }

    fn file(&mut self, prefix: &str, path: Option<PathBuf>, parent: State, default_file: bool) {
        let path = path.and_then(|p| p.canonicalize().ok());
        let name = path.as_ref().and_then(|p| self.build.snapshot.relative(p));
        let read = || {
            let (path, name) = path.as_ref().zip(name.as_ref())?;
            let bytes = usize::try_from(path.metadata().ok()?.len()).ok()?;
            if bytes > self.budget
                || bytes > 2 * 1024 * 1024
                || self.visiting.len() >= 48
                || self.visiting.contains(path)
                || self.inventory.modules.len() >= 4096
            {
                return None;
            }
            let text = fs::read_to_string(path).ok()?;
            if text.len() != bytes {
                return None;
            }
            verificable::check_source_limits(&text).ok()?;
            let parsed = syn::parse_file(&text).ok()?;
            Some((path, name.clone(), text, parsed))
        };
        let Some((path, name, text, parsed)) = read() else {
            if parent == State::Excluded {
                self.module(prefix, name, State::Excluded);
            } else {
                self.module(prefix, name, State::Unresolved);
                self.gap(
                    prefix,
                    "module outside the source snapshot, unreadable or over the analysis limits",
                );
            }
            return;
        };
        let digest = Sha256::digest(text.as_bytes());
        if !self.build.snapshot.matches(path, &digest) {
            self.module(prefix, Some(name), State::Unresolved);
            self.gap(prefix, "module source changed during the inventory");
            return;
        }
        // Include excluded modules we actually inspected, once per path.
        // Neither unrelated workspace files nor rustc's env records belong here.
        self.inventory.sources.insert(name.clone(), hex(&digest));
        self.budget -= text.len();
        let mut state = parent;
        if state == State::Compiled {
            if self.build.files.contains(path) {
                self.used.insert(path.clone());
            } else {
                state = State::Unresolved;
                self.gap(prefix, "module absent from rustc dep-info");
            }
        }
        let gate = self.build.cfg.gate(&parsed.attrs);
        state = state.under(&gate);
        if state == State::Unresolved {
            self.gap(prefix, "unresolved crate or module attributes");
        }
        let offset = usize::from(text.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
            + parsed.shebang.as_ref().map_or(0, String::len);
        let file = File {
            name,
            text: &text[offset..],
            offset,
        };
        self.module(prefix, Some(file.name.clone()), state);
        let explicit = path.parent().unwrap().to_owned();
        let default = if default_file && path.file_name().is_some_and(|n| n != "mod.rs") {
            explicit.join(path.file_stem().unwrap())
        } else {
            explicit.clone()
        };
        let scope = Scope {
            name: prefix.into(),
            state,
            dir: Directory { explicit, default },
        };
        self.visiting.insert(path.clone());
        self.items(&file, &scope, &parsed.items);
        self.visiting.remove(path);
        if state == State::Compiled {
            self.macros.macro_use(&parsed.attrs);
        }
    }

    fn child(
        &mut self,
        file: &File<'_>,
        scope: &Scope,
        module: &syn::ItemMod,
        gate: &Gate,
        state: State,
    ) {
        let local = module.ident.unraw().to_string();
        let name = qualify(&scope.name, &local);
        if let Some((_, items)) = &module.content {
            let base = gate.path.as_ref().map_or_else(
                || scope.dir.default.join(&local),
                |path| scope.dir.explicit.join(path),
            );
            let dir = Directory {
                explicit: base.clone(),
                default: base,
            };
            self.module(&name, Some(file.name.clone()), state);
            self.items(file, &Scope { name, dir, state }, items);
        } else {
            self.file(
                &name,
                scope.dir.child(&local, gate),
                state,
                gate.path.is_none(),
            );
        }
    }

    fn items(&mut self, file: &File<'_>, scope: &Scope, items: &[Item]) {
        let mut projection = Projection::new(file, items);
        let outer = self.macros.enter(&mut self.build.cfg, items);
        if !matches!(
            self.build.context.settings.identity.edition.as_str(),
            "2021" | "2024"
        ) {
            projection.block("proofs require Rust 2021 or 2024");
        }
        for item in items {
            let Some(attrs) = attrs(item) else {
                if scope.state != State::Excluded {
                    self.gap(&scope.name, "unrecognized Rust item");
                    projection.block("unresolved enclosing module context");
                }
                continue;
            };
            let gate = self.build.cfg.gate(attrs);
            let state = scope.state.under(&gate);
            let span = item.span();
            projection.apply(state, span.byte_range(), attrs);
            if state == State::Unresolved
                && scope.state == State::Compiled
                && !matches!(item, Item::Fn(_))
            {
                self.gap(
                    &format!("{}:{}", file.name, span.start().line),
                    "attribute or conditional expansion may replace items",
                );
            }
            if state == State::Compiled && gate.derive {
                self.gap(
                    &format!("{}:{}", file.name, span.start().line),
                    "derive-generated implementations are not inventoried",
                );
            }
            if state == State::Compiled && !matches!(item, Item::Mod(_) | Item::Macro(_)) {
                self.nested(&file.name, &scope.name, item);
            }
            match item {
                Item::Mod(module) => {
                    if let Some((braces, _)) = &module.content {
                        projection.mask(
                            braces.span.open().byte_range().end
                                ..braces.span.close().byte_range().start,
                        );
                    }
                    self.child(file, scope, module, &gate, state);
                }
                Item::Fn(f) => {
                    let name = f.sig.ident.unraw().to_string();
                    let index = self.add(
                        file,
                        qualify(&scope.name, &name),
                        "function",
                        span,
                        state,
                        Some(&f.block),
                    );
                    if state == State::Compiled {
                        projection.candidates.push((index, name));
                    }
                }
                Item::Impl(block) => {
                    let ty = owner(block);
                    for assoc in &block.items {
                        let (attrs, generated): (&[Attribute], bool) = match assoc {
                            syn::ImplItem::Fn(f) => (&f.attrs, false),
                            syn::ImplItem::Const(c) => (&c.attrs, false),
                            syn::ImplItem::Type(t) => (&t.attrs, false),
                            syn::ImplItem::Macro(m) => (&m.attrs, true),
                            _ => (&[], true),
                        };
                        let method = state.under(&self.build.cfg.gate(attrs));
                        projection.apply(method, assoc.span().byte_range(), attrs);
                        if let syn::ImplItem::Fn(f) = assoc {
                            let local = qualify(&ty, &f.sig.ident.unraw().to_string());
                            let name = qualify(&scope.name, &local);
                            let index =
                                self.add(file, name, "method", f.span(), method, Some(&f.block));
                            if method == State::Compiled && block.trait_.is_none() {
                                projection.candidates.push((index, local));
                            }
                        } else if (generated && method == State::Compiled)
                            || method == State::Unresolved
                        {
                            self.gap(&qualify(&scope.name, &ty), "unexpanded associated items");
                            projection.block("unresolved enclosing module context");
                        }
                    }
                }
                Item::Trait(tr) => {
                    let ty = qualify(&scope.name, &tr.ident.unraw().to_string());
                    for assoc in &tr.items {
                        if let syn::TraitItem::Fn(f) = assoc {
                            let state = state.under(&self.build.cfg.gate(&f.attrs));
                            let name = qualify(&ty, &f.sig.ident.unraw().to_string());
                            self.add(
                                file,
                                name,
                                "trait_method",
                                f.span(),
                                state,
                                f.default.as_ref(),
                            );
                        } else if state == State::Compiled
                            && match assoc {
                                syn::TraitItem::Macro(m) => !self.build.cfg.gate(&m.attrs).excluded,
                                syn::TraitItem::Verbatim(_) => true,
                                _ => false,
                            }
                        {
                            self.gap(&ty, "unexpanded trait items");
                        }
                    }
                }
                Item::ForeignMod(block) => {
                    for assoc in &block.items {
                        if let syn::ForeignItem::Fn(f) = assoc {
                            let state = state.under(&self.build.cfg.gate(&f.attrs));
                            let name = qualify(&scope.name, &f.sig.ident.unraw().to_string());
                            self.add(file, name, "foreign_function", f.span(), state, None);
                        } else if state == State::Compiled
                            && match assoc {
                                syn::ForeignItem::Macro(m) => {
                                    !self.build.cfg.gate(&m.attrs).excluded
                                }
                                syn::ForeignItem::Verbatim(_) => true,
                                _ => false,
                            }
                        {
                            self.gap(&scope.name, "unexpanded foreign items");
                        }
                    }
                }
                Item::Macro(m) if state == State::Compiled => {
                    if self.macros.record_definition(m) {
                        continue;
                    }
                    let name = format!(
                        "{}! at {}:{}",
                        path_name(&m.mac.path),
                        file.name,
                        span.start().line
                    );
                    self.gap(
                        &qualify(&scope.name, &name),
                        "item macro expansion is unresolved",
                    );
                    projection.block("unresolved enclosing module context");
                }
                _ => {}
            }
        }
        self.macros.scope = outer;
        projection.select(&mut self.inventory, file.offset);
    }

    fn add(
        &mut self,
        file: &File<'_>,
        name: String,
        kind: &'static str,
        span: proc_macro2::Span,
        state: State,
        body: Option<&syn::Block>,
    ) -> usize {
        let (status, reason) = match state {
            State::Compiled => ("unsupported", "outside the standalone proof subset"),
            State::Excluded => (
                "excluded",
                "cfg, test attribute or enclosing module excludes this item",
            ),
            State::Unresolved => {
                self.gap(&name, "cannot establish this declaration's build status");
                ("unresolved", "unresolved item or module context")
            }
        };
        let range = span.byte_range();
        let header_sha256 = body.map(|b| {
            let end = b.brace_token.span.open().byte_range().end;
            hex(&Sha256::digest(&file.text.as_bytes()[range.start..end]))
        });
        let index = self.inventory.items.len();
        self.inventory.items.push(Row {
            name,
            kind,
            file: file.name.clone(),
            line: span.start().line,
            start: file.offset + range.start,
            end: file.offset + range.end,
            compilation: state,
            status,
            reason: Some(reason.into()),
            selected: false,
            proved: false,
            mode: None,
            header_sha256,
            requires: None,
            precondition: None,
            proof: None,
            open_goals: None,
        });
        index
    }
}
