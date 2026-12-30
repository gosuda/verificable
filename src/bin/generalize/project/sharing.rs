//! Follow visible include! calls in item macros without expanding a macro,
//! choosing a matching arm or running project code.
use super::{
    Directory, Search, explicit_path, fixed_file_name, inactive, include_string, literal_rule,
    macro_args,
};
use proc_macro2::{Ident, TokenStream, TokenTree as Tree};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use syn::{
    Expr, Item, ItemMacro, Macro, Token, UseTree,
    ext::IdentExt,
    parse::{ParseStream, Parser},
};

pub(super) struct Site {
    pub(super) path: Option<String>,
    pub(super) file_name: Option<String>,
    pub(super) line: usize,
}

#[derive(Default)]
struct Calls {
    fixed: Vec<(String, Macro)>,
    forwards: BTreeSet<String>,
    callbacks: Vec<Macro>,
}

#[derive(Default)]
struct Scope {
    rules: BTreeMap<String, Calls>,
    shadows: Vec<Item>,
}

fn site(args: &Macro, item: &ItemMacro, prior: &[Item], manifest: &Path, shadows: &[Item]) -> Site {
    let args = macro_args::<Expr>(args).filter(|args| args.len() == 1);
    let arg = args.as_ref().and_then(|args| args.first());
    let mut path = arg
        .and_then(|e| include_string(e, manifest, shadows))
        .filter(|path| !path.is_empty());
    // A generated include could have been preceded by a new definition.
    if path.is_none() && super::is_include(item) && item.attrs.is_empty() {
        path = arg.and_then(|e| literal_rule(e, prior));
    }
    Site {
        path,
        file_name: arg.and_then(|e| file_name(e, shadows)),
        line: item.mac.bang_token.span.start().line,
    }
}

// Keep the literal suffix of concat!($dir, "/cases.rs") when a metavariable
// prevents parsing the argument list as expressions.
fn file_name(expr: &Expr, shadows: &[Item]) -> Option<String> {
    if let Some(name) = fixed_file_name(expr, shadows) {
        return Some(name);
    }
    let Expr::Macro(call) = expr else { return None };
    let mut tokens: Vec<_> = call.mac.tokens.clone().into_iter().collect();
    let comma = |token: &Tree| matches!(token, Tree::Punct(p) if p.as_char() == ',');
    if tokens.last().is_some_and(comma) {
        tokens.pop();
    }
    let last @ Tree::Literal(_) = tokens.pop()? else {
        return None;
    };
    if !tokens.last().is_some_and(comma) {
        return None;
    }
    let mut suffix = call.clone();
    suffix.mac.tokens = TokenStream::from(last);
    fixed_file_name(&Expr::Macro(suffix), shadows)
}

// Only a single parameter passed on unchanged can supply the next call's
// argument. More complex uses of metavariables leave an unresolved path.
fn parameter(matcher: TokenStream) -> Option<Ident> {
    let parse = |input: ParseStream| {
        input.parse::<Token![$]>()?;
        let name = input.parse::<Ident>()?;
        input.parse::<Token![:]>()?;
        let kind = input.parse::<Ident>()?;
        input.parse::<Option<Token![,]>>()?;
        Ok(matches!(kind.to_string().as_str(), "literal" | "expr" | "tt").then_some(name))
    };
    parse.parse2(matcher).ok().flatten()
}

fn forwards(args: TokenStream, parameter: &Ident) -> bool {
    let parse = |input: ParseStream| {
        input.parse::<Token![$]>()?;
        let name = input.parse::<Ident>()?;
        input.parse::<Option<Token![,]>>()?;
        Ok(name == *parameter)
    };
    parse.parse2(args).unwrap_or(false)
}

fn calls(tokens: TokenStream, parameter: Option<&Ident>, found: &mut Calls) {
    let tokens: Vec<_> = tokens.into_iter().collect();
    for (index, token) in tokens.iter().enumerate() {
        if let Tree::Group(group) = token {
            calls(group.stream(), parameter, found);
        }
        if let [Tree::Ident(name), Tree::Punct(bang), Tree::Group(args), ..] = &tokens[index..]
            && bang.as_char() == '!'
            && let Ok(mac) = syn::parse2(tokens[index..index + 3].iter().cloned().collect())
        {
            let name = name.unraw().to_string();
            if matches!(tokens[..index].last(), Some(Tree::Punct(p)) if p.as_char() == '$') {
                found.callbacks.push(mac);
            } else if parameter.is_some_and(|p| forwards(args.stream(), p)) {
                found.forwards.insert(name);
            } else {
                found.fixed.push((name, mac));
            }
        }
    }
}

fn aliases(tree: &UseTree, scope: &mut Scope) {
    match tree {
        UseTree::Path(path) => aliases(&path.tree, scope),
        UseTree::Group(group) => {
            for member in &group.items {
                aliases(member, scope);
            }
        }
        UseTree::Rename(rename) => {
            scope
                .rules
                .entry(rename.rename.unraw().to_string())
                .or_default()
                .forwards
                .insert(rename.ident.unraw().to_string());
        }
        _ => {}
    }
}

// Skip matchers. Consider every transcriber, including calls nested inside
// groups or delegated to helpers.
fn collect_rules(items: &[Item], local: bool, scope: &mut Scope) {
    for item in items {
        if local
            && let Item::Use(import) = item
            && !inactive(&import.attrs)
        {
            aliases(&import.tree, scope);
        }
        if let Item::Mod(child) = item
            && let Some((_, items)) = &child.content
            && !inactive(&child.attrs)
        {
            let imports = child.attrs.iter().any(|a| a.path().is_ident("macro_use"));
            collect_rules(items, local && imports, scope);
        }
        let Item::Macro(rule) = item else { continue };
        let Some(name) = &rule.ident else { continue };
        if !rule.mac.path.is_ident("macro_rules")
            || inactive(&rule.attrs)
            || !local && !rule.attrs.iter().any(|a| a.path().is_ident("macro_export"))
        {
            continue;
        }
        if name == "concat" || name == "env" {
            scope.shadows.push(item.clone());
        }
        let body = scope.rules.entry(name.unraw().to_string()).or_default();
        let tokens: Vec<_> = rule.mac.tokens.clone().into_iter().collect();
        for arm in tokens.windows(4) {
            if let [
                Tree::Group(input),
                Tree::Punct(eq),
                Tree::Punct(gt),
                Tree::Group(output),
            ] = arm
                && eq.as_char() == '='
                && gt.as_char() == '>'
            {
                calls(output.stream(), parameter(input.stream()).as_ref(), body);
            }
        }
    }
}

// For a call such as $loader!(), consider identifiers supplied by the caller.
fn callbacks<'a>(args: &Macro, scopes: &'a [Scope]) -> impl Iterator<Item = &'a str> {
    args.tokens.clone().into_iter().filter_map(|token| {
        let Tree::Ident(id) = token else { return None };
        let name = id.unraw().to_string();
        if name == "include" {
            return Some("include");
        }
        scopes
            .iter()
            .find_map(|s| s.rules.get_key_value(&name).map(|(key, _)| key.as_str()))
    })
}

fn visit(items: &[Item], manifest: &Path, scopes: &mut Vec<Scope>, sites: &mut Vec<Site>) {
    let mut scope = Scope::default();
    collect_rules(items, true, &mut scope);
    scopes.push(scope);
    // A textually scoped macro can also shadow a builtin in a child module.
    let shadows: Vec<_> = scopes.iter().flat_map(|s| &s.shadows).cloned().collect();
    for (index, item) in items.iter().enumerate() {
        let item = match item {
            Item::Mod(child) if !inactive(&child.attrs) => {
                if let Some((_, items)) = &child.content {
                    visit(items, manifest, scopes, sites);
                }
                continue;
            }
            Item::Macro(item) if item.ident.is_none() && !inactive(&item.attrs) => item,
            _ => continue,
        };
        let mut roots = Calls::default();
        if let Some(segment) = item.mac.path.segments.last() {
            roots
                .fixed
                .push((segment.ident.unraw().to_string(), item.mac.clone()));
        }
        calls(item.mac.tokens.clone(), None, &mut roots);

        // A recursive rule can return to the same name and argument site.
        // Do not grow token streams or recurse along the call graph.
        let mut seen = BTreeSet::new();
        let mut fixed = BTreeSet::new();
        let mut pending: Vec<_> = roots
            .fixed
            .iter()
            .map(|(name, mac)| (name.as_str(), mac))
            .collect();
        while let Some((name, args)) = pending.pop() {
            if !seen.insert((name, std::ptr::from_ref(args))) {
                continue;
            }
            if name == "include" {
                sites.push(site(args, item, &items[..index], manifest, &shadows));
            }
            // Calls with their own argument do not depend on the caller.
            let first = fixed.insert(name);
            for body in scopes.iter().filter_map(|scope| scope.rules.get(name)) {
                if first {
                    pending.extend(body.fixed.iter().map(|(name, mac)| (name.as_str(), mac)));
                }
                pending.extend(body.forwards.iter().map(|name| (name.as_str(), args)));
                if !body.callbacks.is_empty() {
                    for target in callbacks(args, scopes) {
                        pending.extend(body.callbacks.iter().map(|mac| (target, mac)));
                    }
                }
            }
        }
    }
    scopes.pop();
}

fn has_calls(items: &[Item]) -> bool {
    items.iter().any(|item| match item {
        Item::Macro(m) => m.ident.is_none() && !inactive(&m.attrs),
        Item::Mod(m) if !inactive(&m.attrs) => m
            .content
            .as_ref()
            .is_some_and(|(_, items)| has_calls(items)),
        _ => false,
    })
}

// Defer calls that may depend on an out-of-line #[macro_use] module.
// Its source must first pass the ordinary workspace and file checks.
pub(super) fn imports(items: &[Item], dir: &Directory) -> Vec<PathBuf> {
    let mut imports = Vec::new();
    for item in items {
        let Item::Mod(child) = item else { continue };
        if child.content.is_some()
            || inactive(&child.attrs)
            || !child.attrs.iter().any(|a| a.path().is_ident("macro_use"))
        {
            continue;
        }
        let Ok(path) = explicit_path(&child.attrs) else {
            continue;
        };
        let path = path.map(|path| dir.explicit.join(path));
        if let Ok((path, _)) = dir.child(&child.ident.unraw().to_string(), path)
            && let Ok(real) = path.canonicalize()
        {
            imports.push(real);
        }
    }
    imports
}

pub(super) fn includes(
    search: &Search<'_>,
    file: &Path,
    items: &[Item],
    imports: &[PathBuf],
) -> Vec<Site> {
    if !has_calls(items)
        || !search.active.iter().chain(imports).any(|path| {
            search
                .files
                .get(path)
                .is_some_and(|src| src.text.contains("include"))
        })
    {
        return Vec::new();
    }
    let mut scopes = Vec::new();
    // Out-of-line modules can invoke a macro from a parent file. Resolve
    // relative include paths at the invocation, not at the declaration.
    for path in search.active.iter().chain(imports) {
        if path != file
            && let Some(source) = search.files.get(path)
            && source.text.contains("macro_rules")
            && let Ok(file) = syn::parse_file(&source.text)
        {
            let mut scope = Scope::default();
            collect_rules(&file.items, true, &mut scope);
            scopes.push(scope);
        }
    }
    let mut sites = Vec::new();
    visit(items, search.manifest_dir, &mut scopes, &mut sites);
    sites
}
