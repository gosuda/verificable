//! Cargo decides which packages and targets exist. Follow their module
//! declarations rather than treating every .rs file under tests/ as a test.
mod modules;
mod names;

use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use syn::{Attribute, Expr, Item, Lit, Meta};

pub(super) struct Project {
    pub root: PathBuf,
    pub build: PathBuf,
    pub manifests: BTreeMap<PathBuf, String>,
    pub files: BTreeMap<PathBuf, Source>,
    pub packages: Vec<Package>,
    unresolved: Vec<UnresolvedInclude>,
}

struct UnresolvedInclude {
    package: String,
    file_name: Option<String>,
    reason: String,
}

impl Project {
    pub fn possible_include(&self, package: &Package, path: &Path) -> Option<&str> {
        let name = path.file_name().and_then(|n| n.to_str());
        self.unresolved
            .iter()
            .find(|site| {
                site.package != package.name
                    && site
                        .file_name
                        .as_deref()
                        .zip(name)
                        .is_none_or(|(a, b)| a.eq_ignore_ascii_case(b))
            })
            .map(|site| site.reason.as_str())
    }
}

pub(super) struct Source {
    pub text: String,
    // syn::parse_file removes the BOM and shebang before assigning spans.
    pub offset: usize,
    pub shared: bool,
}

impl Source {
    pub fn code(&self) -> &str {
        &self.text[self.offset..]
    }
}

pub(super) struct Package {
    pub name: String,
    pub targets: Vec<Target>,
}

pub(super) struct Target {
    pub kind: &'static str,
    pub extern_prelude: bool,
    pub name: String,
    pub path: PathBuf,
    pub selected: bool,
    pub hold: Option<String>,
    pub modules: Vec<Module>,
    pub exclusions: Vec<String>,
}

pub(super) struct Module {
    pub path: PathBuf,
    pub name: String,
    pub test_only: bool,
    pub items: Vec<Item>,
    pub hold: Option<String>,
}

impl Module {
    pub fn qualify(&self, name: &str) -> String {
        qualify(&self.name, name)
    }
}

fn qualify(module: &str, name: &str) -> String {
    // libtest retains raw identifiers in both module and test names.
    if module.is_empty() {
        name.into()
    } else {
        format!("{module}::{name}")
    }
}

pub(super) fn is_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().segments.last().is_some_and(|s| {
            matches!(
                s.ident.to_string().as_str(),
                "test" | "rstest" | "test_case"
            )
        }) || a.path().is_ident("cfg_attr")
            && a.parse_args_with(
                syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|args| args.iter().skip(1).any(|attr| attr.path().is_ident("test")))
    })
}

pub(super) fn cfg_test(attr: &Attribute) -> bool {
    attr.path().is_ident("cfg")
        && attr
            .parse_args::<syn::Ident>()
            .is_ok_and(|flag| flag == "test")
}

// An empty disjunction is false for every target and feature selection.
fn inactive(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && matches!(attr.parse_args::<Meta>(), Ok(Meta::List(list))
                if list.path.is_ident("any") && list.tokens.is_empty())
    })
}

fn module_guard(attrs: &[Attribute], path: &Path) -> Option<String> {
    for a in attrs {
        if cfg_test(a) || a.path().is_ident("path") || names::inert(a.path()) {
            continue;
        }
        let attr = names::attribute(a).at(path);
        if a.path().is_ident("cfg") || a.path().is_ident("cfg_attr") {
            return Some(format!(
                "conditional module ({attr}). Review the active cfg and features"
            ));
        }
        return Some(format!("unsupported module or crate {attr}"));
    }
    None
}

fn literal_path(meta: &Meta) -> Option<String> {
    if meta.path().is_ident("path")
        && let Meta::NameValue(value) = meta
        && let Expr::Lit(lit) = &value.value
        && let Lit::Str(text) = &lit.lit
    {
        return Some(text.value());
    }
    None
}

fn explicit_path(attrs: &[Attribute]) -> Result<Option<String>, String> {
    let mut path = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("path")) {
        if path.is_some() {
            return Err("expected one literal #[path]".into());
        }
        path = Some(literal_path(&attr.meta).ok_or("expected one literal #[path]")?);
    }
    Ok(path)
}

// Any literal alternative can make another target an owner. Discovery does
// not evaluate the cfg predicate or try to expand arbitrary Rust macros.
fn conditional_paths(meta: &Meta, paths: &mut BTreeSet<String>) {
    if let Meta::List(list) = meta
        && list.path.is_ident("cfg_attr")
        && let Ok(args) = list
            .parse_args_with(syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated)
    {
        for attr in args.iter().skip(1) {
            if let Some(path) = literal_path(attr) {
                paths.insert(path);
            } else {
                conditional_paths(attr, paths);
            }
        }
    }
}

fn macro_args<T: syn::parse::Parse>(
    mac: &syn::Macro,
) -> Option<syn::punctuated::Punctuated<T, syn::Token![,]>> {
    mac.parse_body_with(syn::punctuated::Punctuated::parse_terminated)
        .ok()
}

fn builtin_name<'a>(mac: &'a syn::Macro, prior: &[Item]) -> Option<&'a syn::Ident> {
    let path = &mac.path.segments;
    match path.len() {
        1 => {
            let name = &path[0].ident;
            let shadowed = prior
                .iter()
                .any(|item| matches!(item, Item::Macro(rule) if rule.ident.as_ref() == Some(name)));
            (!shadowed).then_some(name)
        }
        2 if path[0].ident == "std" || path[0].ident == "core" => Some(&path[1].ident),
        _ => None,
    }
}

// Recognize only complete static strings. Never expand user macros, consult
// the invoking process's environment or guess the value of a missing piece.
fn include_string(expr: &Expr, manifest_dir: &Path, prior: &[Item]) -> Option<String> {
    match expr {
        Expr::Lit(syn::ExprLit {
            lit: Lit::Str(s), ..
        }) => Some(s.value()),
        Expr::Paren(p) => include_string(&p.expr, manifest_dir, prior),
        Expr::Group(g) => include_string(&g.expr, manifest_dir, prior),
        Expr::Macro(call) => {
            let name = builtin_name(&call.mac, prior)?;
            if name == "concat" {
                return macro_args::<Expr>(&call.mac)?
                    .iter()
                    .map(|part| include_string(part, manifest_dir, prior))
                    .collect();
            }
            if name == "env" {
                let args = macro_args::<syn::LitStr>(&call.mac)?;
                if args.len() == 1 && args[0].value() == "CARGO_MANIFEST_DIR" {
                    return Some(manifest_dir.to_str()?.to_owned());
                }
            }
            None
        }
        _ => None,
    }
}

fn is_include(item: &syn::ItemMacro) -> bool {
    item.mac
        .path
        .segments
        .last()
        .is_some_and(|s| s.ident == "include")
}

// The only local form we read is a single () => { "path" } in this
// module, before the call. No argument substitution or branch selection.
fn literal_rule(expr: &Expr, prior: &[Item]) -> Option<String> {
    let Expr::Macro(call) = expr else { return None };
    let name = call.mac.path.get_ident()?;
    // A prefix cannot rule out imports later in the module. Keep derives opaque.
    if !call.attrs.is_empty() || !call.mac.tokens.is_empty() || names::opaque(prior, None).is_some()
    {
        return None;
    }
    let mut rules = prior.iter().filter_map(|item| match item {
        Item::Macro(rule) if rule.ident.as_ref() == Some(name) => Some(rule),
        _ => None,
    });
    let rule = rules.next()?;
    if !rule.mac.path.is_ident("macro_rules") || !rule.attrs.is_empty() || rules.next().is_some() {
        return None;
    }
    rule.mac
        .parse_body_with(|input: syn::parse::ParseStream| {
            let matcher;
            syn::parenthesized!(matcher in input);
            input.parse::<syn::Token![=>]>()?;
            let body;
            syn::braced!(body in input);
            let path: syn::LitStr = body.parse()?;
            input.parse::<Option<syn::Token![;]>>()?;
            Ok((matcher.is_empty() && body.is_empty() && input.is_empty()).then(|| path.value()))
        })
        .ok()
        .flatten()
}

// A literal final component in concat!(..., "/generated.rs") rules out
// differently named files without reading an environment variable.
fn fixed_file_name(expr: &Expr, prior: &[Item]) -> Option<String> {
    let Expr::Macro(call) = expr else { return None };
    if builtin_name(&call.mac, prior)? != "concat" {
        return None;
    }
    let args = macro_args::<Expr>(&call.mac)?;
    let Expr::Lit(syn::ExprLit {
        lit: Lit::Str(s), ..
    }) = args.last()?
    else {
        return None;
    };
    let value = s.value();
    let (_, name) = value.rsplit_once(std::path::is_separator)?;
    (!matches!(name, "" | "." | "..") && name.is_ascii()).then(|| name.to_owned())
}

// In foo.rs an ordinary mod bar looks in foo/, while a #[path] is
// relative to foo.rs itself. Crate roots and mod.rs use a single base.
struct Directory {
    ordinary: PathBuf,
    explicit: PathBuf,
}

impl Directory {
    fn at(base: PathBuf) -> Self {
        Self {
            ordinary: base.clone(),
            explicit: base,
        }
    }

    fn child(&self, name: &str, path: Option<PathBuf>) -> Result<(PathBuf, Self), String> {
        let flat = self.ordinary.join(format!("{name}.rs"));
        let nested = self.ordinary.join(name).join("mod.rs");
        let (file, subdir) = match path {
            Some(path) => (path, false),
            None => match (flat.is_file(), nested.is_file()) {
                (true, false) => (flat, true),
                (false, true) => (nested, false),
                (true, true) => return Err(format!("both {name}.rs and {name}/mod.rs exist")),
                _ => return Err(format!("cannot find {name}.rs or {name}/mod.rs")),
            },
        };
        let explicit = file.parent().ok_or("missing module directory")?.to_owned();
        let ordinary = if subdir {
            explicit.join(name)
        } else {
            explicit.clone()
        };
        Ok((file, Self { ordinary, explicit }))
    }
}

struct Search<'a> {
    workspace: &'a Path,
    root: &'a Path,
    manifest_dir: &'a Path,
    package: &'a str,
    unresolved: &'a mut Vec<UnresolvedInclude>,
    files: &'a mut BTreeMap<PathBuf, Source>,
    active: BTreeSet<PathBuf>,
    bindings: names::Bindings,
    target: &'a mut Target,
}

impl Search<'_> {
    fn reference(&mut self, path: PathBuf) {
        if let Some(base) = path.parent() {
            let dir = Directory::at(base.to_owned());
            let _ = self.file(&path, String::new(), dir, None, false, false);
        }
    }

    fn file(
        &mut self,
        path: &Path,
        name: String,
        dir: Directory,
        hold: Option<String>,
        test_only: bool,
        visible: bool,
    ) -> Result<(), String> {
        let real = path.canonicalize().map_err(|e| e.to_string())?;
        if !real.starts_with(self.workspace) {
            return Err("source is outside this package".into());
        }
        // A rejected module can still load editable workspace files, including
        // its children. Count those loads without offering the module for edits.
        let rejected = if !real.starts_with(self.root) {
            Some("source is outside this package")
        } else if path
            .ancestors()
            .take_while(|p| *p != self.root)
            .any(Path::is_symlink)
        {
            Some("refusing to edit through a symbolic link")
        } else {
            None
        };
        if self.active.contains(&real) || self.active.len() >= 64 {
            return Err("recursive or excessively deep module tree".into());
        }
        let meta = real.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            return Err("expected a regular Rust file of at most 2 MiB".into());
        }
        let text = fs::read_to_string(&real).map_err(|e| e.to_string())?;
        verificable::check_source_limits(&text).map_err(|e| e.to_string())?;
        let file = syn::parse_file(&text).map_err(|e| format!("Rust parse error: {e}"))?;
        let offset = text.len() - text.trim_start_matches('\u{feff}').len()
            + file.shebang.as_ref().map_or(0, String::len);
        if let Some(source) = self.files.get_mut(&real) {
            if source.text != text {
                return Err("source changed during discovery".into());
            }
            source.shared = true;
        } else {
            self.files.insert(
                real.clone(),
                Source {
                    text,
                    offset,
                    shared: false,
                },
            );
        }
        self.active.insert(real.clone());
        let module = Module {
            path: real.clone(),
            name,
            test_only: test_only || file.attrs.iter().any(cfg_test),
            items: file.items,
            hold: hold.or_else(|| module_guard(&file.attrs, self.relative(&real))),
        };
        if !inactive(&file.attrs) {
            self.items(module, dir, visible && rejected.is_none());
        }
        self.active.remove(&real);
        match rejected {
            Some(reason) => Err(reason.into()),
            None => Ok(()),
        }
    }

    fn includes(&mut self, module: &Module) {
        for (index, item) in module.items.iter().enumerate() {
            let Item::Macro(item) = item else { continue };
            if !is_include(item) || inactive(&item.attrs) {
                continue;
            }
            let args = macro_args::<Expr>(&item.mac).filter(|args| args.len() == 1);
            let arg = args.as_ref().and_then(|args| args.first());
            let prior = &module.items[..index];
            let mut path = arg
                .and_then(|e| include_string(e, self.manifest_dir, prior))
                .filter(|path| !path.is_empty());
            if path.is_none() && item.attrs.is_empty() {
                path = arg.and_then(|e| literal_rule(e, prior));
            }
            // include! is relative to the containing source, even inside
            // inline modules whose ordinary mod declarations use a subdir.
            if let Some(path) = path {
                self.reference(module.path.with_file_name(path));
                continue;
            }
            let path = module
                .path
                .strip_prefix(self.workspace)
                .unwrap_or(&module.path);
            let line = item.mac.bang_token.span.start().line;
            self.unresolved.push(UnresolvedInclude {
                package: self.package.to_owned(),
                file_name: arg.and_then(|e| fixed_file_name(e, prior)),
                reason: format!(
                    "unresolved include! at {}:{line} in another workspace member may load this file",
                    path.display()
                ),
            });
        }
    }

    fn relative<'a>(&self, path: &'a Path) -> &'a Path {
        path.strip_prefix(self.workspace).unwrap_or(path)
    }

    fn items(&mut self, mut module: Module, dir: Directory, visible: bool) {
        let parent = self.bindings.clone();
        if visible {
            self.bindings.extend(&module.items);
            if let Some(site) = names::opaque(&module.items, Some(&self.bindings)) {
                let at = site.at(self.relative(&module.path));
                let reason = format!("{at} can introduce names. Review its expansion");
                self.target.exclusions.push(if module.name.is_empty() {
                    reason.clone()
                } else {
                    format!("{}: {reason}", module.name)
                });
                module.hold.get_or_insert(reason);
            }
        }
        self.includes(&module);
        modules::fold_complements(&mut module.items);
        let mut children = Vec::new();
        for item in &mut module.items {
            let Item::Mod(child) = item else { continue };
            if inactive(&child.attrs) {
                continue;
            }
            if child.content.is_none() {
                let mut alternatives = BTreeSet::new();
                for attr in &child.attrs {
                    conditional_paths(&attr.meta, &mut alternatives);
                }
                for path in alternatives {
                    self.reference(dir.explicit.join(path));
                }
            }
            let ident = child.ident.to_string();
            let plain = ident.trim_start_matches("r#");
            let name = qualify(&module.name, &ident);
            let hold = module
                .hold
                .clone()
                .or_else(|| module_guard(&child.attrs, self.relative(&module.path)));
            let test_only = module.test_only || child.attrs.iter().any(cfg_test);
            let result = explicit_path(&child.attrs).and_then(|path| {
                let path = path.map(|p| dir.explicit.join(p));
                if let Some((_, items)) = child.content.take() {
                    let base = path.unwrap_or_else(|| dir.ordinary.join(plain));
                    children.push((
                        Module {
                            path: module.path.clone(),
                            name,
                            test_only,
                            items,
                            hold,
                        },
                        Directory::at(base),
                    ));
                    Ok(())
                } else {
                    let (file, child_dir) = dir.child(plain, path)?;
                    self.file(&file, name, child_dir, hold, test_only, visible)
                }
            });
            if visible && let Err(reason) = result {
                self.target.exclusions.push(format!(
                    "{}:{} mod {}: {reason}",
                    self.relative(&module.path).display(),
                    child.ident.span().start().line,
                    qualify(&module.name, &ident)
                ));
            }
        }
        if visible {
            self.target.modules.push(module);
        }
        for (child, dir) in children {
            self.items(child, dir, visible);
        }
        self.bindings = parent;
    }
}

fn target_guard(doc: &toml::Table, target: &Value, kind: &str, name: &str) -> Option<String> {
    if target["test"] != true {
        return Some("test = false for this Cargo target".into());
    }
    if target["required-features"]
        .as_array()
        .is_some_and(|f| !f.is_empty())
    {
        return Some(format!(
            "Cargo target requires features {}",
            target["required-features"]
        ));
    }
    // Cargo metadata omits harness=false.
    let section = doc.get(kind)?;
    let entry = if kind == "lib" {
        section
    } else {
        section
            .as_array()?
            .iter()
            .find(|t| t.get("name").and_then(toml::Value::as_str) == Some(name))?
    };
    (entry.get("harness").and_then(toml::Value::as_bool) == Some(false))
        .then(|| "custom Cargo harness (harness = false)".into())
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str, String> {
    value[name]
        .as_str()
        .ok_or_else(|| format!("missing {name} in cargo metadata"))
}

pub(super) fn discover(filter: Option<&str>) -> Result<Project, String> {
    let output = super::cargo()
        .args(["metadata", "--no-deps", "--frozen", "--format-version", "1"])
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let data: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let root = PathBuf::from(field(&data, "workspace_root")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    // Cargo paths may lack the verbatim prefix returned by canonicalize
    // on Windows. Compare existing paths in the same representation.
    let build = PathBuf::from(field(&data, "target_directory")?);
    let mut project = Project {
        root,
        build: build.canonicalize().unwrap_or(build),
        manifests: BTreeMap::new(),
        files: BTreeMap::new(),
        packages: Vec::new(),
        unresolved: Vec::new(),
    };
    let defaults = data["workspace_default_members"]
        .as_array()
        .ok_or("missing Cargo default members")?;
    let members = data["workspace_members"]
        .as_array()
        .ok_or("missing Cargo workspace members")?;
    let packages = data["packages"]
        .as_array()
        .ok_or("missing Cargo packages")?;
    let mut matched = false;
    for id in members {
        let package = packages
            .iter()
            .find(|p| p["id"] == *id)
            .ok_or("missing workspace package")?;
        let default = defaults.contains(id);
        let manifest = Path::new(field(package, "manifest_path")?);
        // Keep Cargo's spelling for env!("CARGO_MANIFEST_DIR") inside concat!.
        let manifest_dir = manifest.parent().ok_or("missing package directory")?;
        let root = manifest_dir.canonicalize().map_err(|e| e.to_string())?;
        let contents = fs::read_to_string(manifest).map_err(|e| e.to_string())?;
        let doc: toml::Table = contents
            .parse()
            .map_err(|e| format!("invalid Cargo.toml: {e}"))?;
        project.manifests.insert(root.join("Cargo.toml"), contents);
        let mut found = Package {
            name: field(package, "name")?.into(),
            targets: Vec::new(),
        };
        for t in package["targets"]
            .as_array()
            .ok_or("missing Cargo targets")?
        {
            let kind = match t["kind"][0].as_str() {
                Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro") => "lib",
                Some("bin") => "bin",
                Some("test") => "test",
                Some("example") => "example",
                Some("bench") => "bench",
                Some("custom-build") => "custom-build",
                _ => continue,
            };
            let name = field(t, "name")?;
            // Selection only limits the report. Even non-default packages and
            // targets outside cargo test may load a selected test's source.
            let visible = default
                && match kind {
                    "example" | "bench" => t["test"] == true,
                    "custom-build" => false,
                    _ => true,
                };
            let selected = visible && filter.is_none_or(|pick| kind == "test" && pick == name);
            matched |= selected;
            let path = PathBuf::from(field(t, "src_path")?);
            let base = path.parent().ok_or("missing target directory")?.to_owned();
            let dir = Directory::at(base);
            let mut target = Target {
                kind,
                extern_prelude: matches!(t["edition"].as_str(), Some("2018" | "2021" | "2024")),
                name: name.into(),
                path: path.canonicalize().unwrap_or_else(|_| path.clone()),
                selected,
                hold: target_guard(&doc, t, kind, name),
                modules: Vec::new(),
                exclusions: Vec::new(),
            };
            let mut search = Search {
                workspace: &project.root,
                root: &root,
                manifest_dir,
                package: &found.name,
                unresolved: &mut project.unresolved,
                files: &mut project.files,
                active: BTreeSet::new(),
                bindings: names::Bindings::default(),
                target: &mut target,
            };
            if let Err(reason) = search.file(&path, String::new(), dir, None, false, visible) {
                target
                    .exclusions
                    .push(format!("{}: {reason}", path.display()));
            }
            if visible {
                modules::deduplicate(&mut target, &project.files);
                found.targets.push(target);
            }
        }
        if default {
            project.packages.push(found);
        }
    }
    if let Some(name) = filter
        && !matched
    {
        return Err(format!(
            "no Cargo integration test target named {name:?} in the default members"
        ));
    }
    Ok(project)
}
