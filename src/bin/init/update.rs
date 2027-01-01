//! Preview or explicitly replace a registration made by this generator.
use super::{
    MANIFEST, MARKER, Pin, ProofTemplate, REREGISTER, Registration, TEST, cargo, checkout_text,
    manifest, package_file, test_source, unchanged,
};
use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use syn::{Expr, ImplItemFn, Lit, Meta, Pat, spanned::Spanned, visit::Visit};
use tempfile::Builder;
use verificable::{Mode, Scan, check_source_limits};

const REFUSE: &str = "expected an unedited tests/verificable.rs from this version of init. Review older or custom tests, preserve them and run cargo verificable init to register again";

// Parse literal initializers only. No code from the previous test is executed.
#[derive(Default)]
struct Fields<'a>(HashMap<String, &'a Expr>);

impl<'a> Visit<'a> for Fields<'a> {
    fn visit_local(&mut self, local: &'a syn::Local) {
        if let Pat::Ident(id) = &local.pat
            && let Some(init) = &local.init
        {
            self.0.insert(id.ident.to_string(), &init.expr);
        }
        syn::visit::visit_local(self, local);
    }
}

fn string(expr: &Expr) -> Option<String> {
    if let Expr::Lit(lit) = expr
        && let Lit::Str(value) = &lit.lit
    {
        return Some(value.value());
    }
    None
}

fn pair(expr: &Expr) -> Option<(&Expr, &Expr)> {
    let Expr::Tuple(pair) = expr else { return None };
    Some((pair.elems.first()?, pair.elems.last()?))
}

// Print clauses and signatures, never the implementation. The header is
// itself an untrusted string literal, so guard it separately before parsing.
fn parts(header: &str) -> Option<[Option<String>; 3]> {
    let item = format!("{header}}}");
    check_source_limits(&item).ok()?;
    let f = syn::parse_str::<ImplItemFn>(&item).ok()?;
    let start = match f.vis {
        syn::Visibility::Inherited => f.sig.span(),
        _ => f.vis.span(),
    }
    .byte_range()
    .start;
    let end = f.block.brace_token.span.open().byte_range();
    if end.end != header.len() {
        return None;
    }
    let mut result = [
        None,
        None,
        Some(header.get(start..end.start)?.trim().to_owned()),
    ];
    for attr in &f.attrs {
        let Meta::List(list) = &attr.meta else {
            continue;
        };
        let index = match list.path.segments.last()?.ident.to_string().as_str() {
            "requires" => 0,
            "ensures" => 1,
            _ => continue,
        };
        let span = list.delimiter.span();
        result[index] = Some(
            header
                .get(span.open().byte_range().end..span.close().byte_range().start)?
                .to_owned(),
        );
    }
    Some(result)
}

fn decode(text: &str) -> Option<(Registration, bool, bool)> {
    let own_library = match text.lines().next()? {
        MARKER => false,
        super::SELF_MARKER => true,
        _ => return None,
    };
    check_source_limits(text).ok()?;
    let syntax = syn::parse_file(text).ok()?;
    let mut fields = Fields::default();
    fields.visit_file(&syntax);
    let file = string(fields.0.get("file")?)?;
    let Expr::Try(call) = fields.0.get("scan")? else {
        return None;
    };
    let Expr::Call(scan) = &*call.expr else {
        return None;
    };
    let function = match scan.args.last()? {
        Expr::Call(some) => Some(string(some.args.first()?)?),
        Expr::Path(_) => None,
        _ => return None,
    };
    let Expr::Array(pins) = fields.0.get("pins")? else {
        return None;
    };
    let mut targets = Vec::new();
    for entry in &pins.elems {
        let (identity, header) = pair(entry)?;
        let name = string(pair(identity)?.0)?;
        let header = string(header)?;
        let [pre, post, _] = parts(&header)?;
        let mode = if post.is_some() {
            Mode::Contracts
        } else {
            Mode::PanicFreedom
        };
        targets.push(Pin {
            name,
            mode,
            requires: pre.is_some(),
            header,
        });
    }
    let mut excluded = Vec::new();
    if let Some(Expr::Array(items)) = fields.0.get("registered") {
        for entry in &items.elems {
            let (kind, name) = pair(entry)?;
            excluded.push((string(kind)?, string(name)?));
        }
    }
    // Select a candidate without invoking Cargo. The exact regeneration
    // below checks the edition lookup and verifier call as well as the pins.
    let template = if fields.0.contains_key("edition") {
        ProofTemplate::PackageEdition
    } else {
        ProofTemplate::Rust2024
    };
    let saved = Registration {
        template,
        file,
        function,
        targets,
        excluded,
    };
    // Never patch a template, trust a marker alone or discard other tests.
    let accounting = fields.0.contains_key("check");
    (!saved.targets.is_empty()
        && checkout_text(
            &test_source(&saved, own_library, accounting),
            text.as_bytes(),
        ) == text)
        .then_some((saved, own_library, accounting))
}

fn preview(
    old: &Registration,
    new: &Registration,
    scan: &Scan,
    source: &str,
) -> Result<(), String> {
    let selector = old.function.as_deref().map_or_else(
        || "automatic".to_owned(),
        |name| format!("--function {name:?}"),
    );
    println!(
        "File {:?}, selector {selector}, scope {} -> {}",
        old.file,
        old.scope(),
        new.scope()
    );
    let mut missing = Vec::new();
    for before in &old.targets {
        let name = &before.name;
        let Some(after) = new.targets.iter().find(|t| &t.name == name) else {
            println!("{name}: removed or no longer supported");
            missing.push((name.as_str(), before.header.as_str()));
            continue;
        };
        if before.header == after.header {
            continue;
        }
        let left = parts(&before.header).ok_or(REFUSE)?;
        let right = parts(&after.header).ok_or("cannot inspect current declaration")?;
        if left == right {
            println!("{name}: header text changed");
        }
        for (i, label) in ["requires", "ensures", "signature"].into_iter().enumerate() {
            if left[i] != right[i] {
                println!(
                    "{name} {label}: {:?} -> {:?}",
                    left[i].as_deref().unwrap_or("<absent>"),
                    right[i].as_deref().unwrap_or("<absent>")
                );
            }
        }
    }
    // Losing an ensures clause can itself remove a target from the scan.
    // Share one fallback parse across missing declarations, for diagnostics only.
    if !missing.is_empty() {
        for change in scan.registered_header_changes(source, &missing) {
            eprintln!(
                "warning: {:?}: {change} (removed or no longer supported)",
                old.file
            );
        }
    }
    for target in &new.targets {
        if !old.targets.iter().any(|t| t.name == target.name) {
            println!("{}: new target ({})", target.name, target.mode);
        }
    }
    if old.excluded != new.excluded {
        println!(
            "Production exclusions: {:?} -> {:?}",
            old.excluded, new.excluded
        );
    }
    Ok(())
}

fn check_coverage(old: &Registration, new: &Registration, scan: &Scan) -> Result<(), String> {
    // Keep every old target and admit newly supported ones. Retain the
    // original restrictions on scope, lost contracts and new assumptions.
    let mut expected: Vec<_> = old
        .targets
        .iter()
        .map(|t| (t.name.as_str(), t.mode))
        .collect();
    let mut conditional: Vec<_> = old
        .targets
        .iter()
        .filter(|t| t.requires)
        .map(|t| t.name.as_str())
        .collect();
    for t in &new.targets {
        if !old.targets.iter().any(|p| p.name == t.name) {
            expected.push((&t.name, t.mode));
            if t.requires {
                conditional.push(&t.name);
            }
        }
    }
    scan.validate_pinned_scope(&expected, old.scope(), &conditional)
        .map_err(|e| e.to_string())?;
    // Both inventories are sorted. Match each occurrence at most once.
    let mut previous = old.excluded.iter();
    if new
        .excluded
        .iter()
        .any(|item| !previous.any(|prior| item == prior))
    {
        return Err("refusing to register new production exclusions".into());
    }
    Ok(())
}

fn test_permissions() -> io::Result<fs::Permissions> {
    if !fs::symlink_metadata("tests")?.is_dir()
        || fs::canonicalize("tests")? != fs::canonicalize(".")?.join("tests")
    {
        return Err(io::Error::other("tests must be a regular directory"));
    }
    if Path::new("tests/verificable/main.rs").try_exists()? {
        return Err(io::Error::other(
            "conflicting test target tests/verificable/main.rs",
        ));
    }
    let file = fs::symlink_metadata(TEST)?;
    if !file.is_file() {
        return Err(io::Error::other("expected a regular test file, not a link"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&file) != 1 {
        return Err(io::Error::other("refusing to replace a hard-linked test"));
    }
    Ok(file.permissions())
}

fn replace(
    original: &str,
    updated: &str,
    registration: &Registration,
    source: &str,
    manifest: &str,
) -> io::Result<PathBuf> {
    let permissions = test_permissions()?;
    if permissions.readonly() {
        return Err(io::Error::other("registered test is read-only"));
    }
    let stage = |contents: &str, suffix: &str| -> io::Result<_> {
        let mut file = Builder::new()
            .prefix("verificable.rs.")
            .suffix(suffix)
            .tempfile_in("tests")?;
        file.write_all(contents.as_bytes())?;
        file.as_file().set_permissions(permissions.clone())?;
        file.as_file().sync_all()?;
        Ok(file)
    };
    let backup = stage(original, ".bak")?;
    let replacement = stage(updated, ".tmp")?;
    // Cargo metadata and staging take time. Recheck every input before
    // committing, and never restore over a concurrent edit.
    let check_inputs = |test: &str| -> io::Result<()> {
        test_permissions()?;
        unchanged(TEST, test)?;
        unchanged(MANIFEST, manifest)?;
        unchanged(&registration.file, source)
    };
    check_inputs(original)?;
    let (_, path) = backup.keep()?;
    if let Err(e) = replacement.persist(TEST) {
        return Err(io::Error::other(format!(
            "cannot replace {TEST}: {e}. Backup at {path:?}"
        )));
    }
    let confirm = cargo::confirm(&registration.template.slot())
        .map_err(io::Error::other)
        .and_then(|_| check_inputs(updated));
    if let Err(error) = confirm {
        let restore = test_permissions()
            .and_then(|_| unchanged(TEST, updated))
            .and_then(|_| unchanged(&path, original))
            .and_then(|_| fs::rename(&path, TEST));
        if let Err(e) = restore {
            return Err(io::Error::other(format!(
                "{error}. Cannot restore {path:?}: {e}"
            )));
        }
        return Err(error);
    }
    Ok(path)
}

pub(super) fn run(apply: bool) -> Result<(), String> {
    test_permissions().map_err(|e| format!("cannot inspect {TEST}: {e}"))?;
    let original = fs::read_to_string(TEST).map_err(|e| format!("cannot read {TEST}: {e}"))?;
    let (old, own_library, accounting) = decode(&original).ok_or(REFUSE)?;
    let (path, file) = package_file(Path::new(&old.file))?;
    if file != old.file {
        return Err("registered source path now resolves to a different file".into());
    }
    let source = fs::read_to_string(path).map_err(|e| format!("cannot read {file:?}: {e}"))?;
    let function = old.function.as_deref();
    let scan = verificable::scan(&source, function).map_err(|e| e.to_string())?;
    let new = Registration::from_scan(old.template, &file, function, &source, &scan)?;
    let updated = test_source(&new, own_library, accounting);
    let updated = checkout_text(&updated, original.as_bytes());
    println!("Registration comparison only. No proof was run.");
    preview(&old, &new, &scan, &source)?;
    check_coverage(&old, &new, &scan)?;
    if updated == original {
        println!("No registration changes. Run cargo test to verify the current implementation.");
        return Ok(());
    }
    if !apply {
        println!("No files changed. After review, run cargo verificable update-reduced --apply.");
        return Ok(());
    }
    check_source_limits(&updated).map_err(|e| e.to_string())?;
    let manifest = manifest()?;
    let current = ProofTemplate::for_package(&manifest)?;
    if old.template == ProofTemplate::Rust2024 && current == ProofTemplate::PackageEdition {
        return Err(REREGISTER.into());
    }
    let slot = old.template.slot();
    let plan = cargo::manifest_plan(&manifest, &slot)?;
    if plan.own_library != own_library || (accounting && !plan.accounting) {
        return Err(REFUSE.into());
    }
    if plan.update.is_some() {
        return Err("missing registered Cargo test target".into());
    }
    cargo::confirm(&slot)?;
    let backup = replace(&original, &updated, &new, &source, &manifest)
        .map_err(|e| format!("cannot update {TEST}: {e}"))?;
    println!("Updated {TEST}. Backup: {backup:?}. Not verified yet. Run cargo test.");
    Ok(())
}
