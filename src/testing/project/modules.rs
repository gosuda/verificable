//! Follow file declarations only. Keep the original text for both the tests
//! and the proof scanner, including the names that module declarations bind.
use super::super::{Class, Edition, analyze, asynchronous, listing};
use crate::{Error, guard, workspace::canonical};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use syn::{Expr, Item, ItemMod, Lit, Meta, spanned::Spanned};

pub(super) struct Root {
    pub path: PathBuf,
    pub edition: Edition,
    pub shadows_tokio: bool,
}

pub(super) struct Source {
    pub path: PathBuf,
    pub edition: Edition,
    pub text: Result<String, Error>,
    pub modules: Modules,
    test_only: bool,
}

#[derive(Default)]
pub(super) struct Modules {
    // Byte offset of the top-level declaration -> reasons it is still unsupported.
    declarations: HashMap<usize, Vec<String>>,
    // The test program must never load a module through an original #[path].
    module_items: HashSet<usize>,
    shadows_tokio: bool,
}

impl Modules {
    pub fn apply(&self, file: &mut analyze::File) {
        file.functions.retain_mut(|function| {
            if let Some(reasons) = self.declarations.get(&function.range.start) {
                if reasons.is_empty() {
                    return false;
                }
                function.plan = Err(reasons.join(". "));
            } else if let Ok(plan) = &function.plan {
                if self.shadows_tokio && plan.uses_tokio {
                    function.plan = Err(asynchronous::advise(
                        "Cargo binds `tokio` to a different package or source than the isolated Tokio checker".into(),
                    ));
                } else if plan.kept.keys().any(|i| self.module_items.contains(i)) {
                    let reason = "depends on a module outside the test program".into();
                    function.plan = Err(if plan.classes.contains(&Class::Async) {
                        asynchronous::advise(reason)
                    } else {
                        reason
                    });
                }
            }
            true
        });
    }
}

// In foo.rs, Rust looks for mod bar in foo/, but an explicit #[path]
// starts next to foo.rs. Crate roots, mod.rs and #[path] files use just
// one directory for both. Inline modules can change it again.
#[derive(Clone, Eq, Hash, PartialEq)]
struct Directory {
    explicit: PathBuf,
    default: PathBuf,
}

impl Directory {
    fn new(parent: &Path, subdir: Option<&str>) -> Self {
        Self {
            explicit: parent.into(),
            default: subdir.map_or_else(|| parent.into(), |name| parent.join(name)),
        }
    }
}

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg")
            && a.parse_args::<syn::Ident>()
                .is_ok_and(|flag| flag == "test")
    })
}

fn override_path(module: &ItemMod) -> Result<Option<String>, String> {
    let mut path = None;
    for attr in &module.attrs {
        if attr.path().is_ident("path") {
            if path.is_none()
                && let Meta::NameValue(value) = &attr.meta
                && let Expr::Lit(lit) = &value.value
                && let Lit::Str(text) = &lit.lit
            {
                path = Some(text.value());
            } else {
                return Err("expected one literal #[path]".into());
            }
        } else if attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr") {
            return Err("the test does not evaluate cfg or cfg_attr".into());
        } else if !listing::builtin(&attr.meta) {
            return Err("an attribute can change the module".into());
        }
    }
    Ok(path)
}

struct Location {
    path: PathBuf,
    directory: Directory,
    edition: Edition,
    shadows_tokio: bool,
}

struct Search<'a> {
    active: &'a HashSet<PathBuf>,
    children: Vec<Location>,
    edition: Edition,
    shadows_tokio: bool,
}

impl Search<'_> {
    fn follow(&mut self, module: &ItemMod, dir: &Directory) -> Result<(), String> {
        if test_only(&module.attrs) {
            return Ok(());
        }
        let name = module.ident.to_string();
        let name = name.trim_start_matches("r#");
        let explicit = override_path(module)?.map(|path| dir.explicit.join(path));
        if let Some((_, items)) = &module.content {
            let parent = explicit.unwrap_or_else(|| dir.default.join(name));
            let inner = Directory::new(&parent, None);
            let mut reasons = Vec::new();
            if items.iter().any(|item| !matches!(item, Item::Mod(_))) {
                reasons.push("items in an inline module are not selected".into());
            }
            for item in items {
                if let Item::Mod(child) = item
                    && let Err(reason) = self.follow(child, &inner)
                {
                    reasons.push(format!("mod {}: {reason}", child.ident));
                }
            }
            return if reasons.is_empty() {
                Ok(())
            } else {
                Err(reasons.join(". "))
            };
        }
        let (path, subdir) = match explicit {
            Some(path) if path.is_file() => (path, None),
            Some(path) => return Err(format!("cannot find {}", path.display())),
            None => {
                let flat = dir.default.join(format!("{name}.rs"));
                let nested = dir.default.join(name).join("mod.rs");
                match (flat.is_file(), nested.is_file()) {
                    (true, false) => (flat, Some(name)),
                    (false, true) => (nested, None),
                    (true, true) => return Err(format!("both {name}.rs and {name}/mod.rs exist")),
                    (false, false) => {
                        return Err(format!("cannot find {name}.rs or {name}/mod.rs"));
                    }
                }
            }
        };
        let directory = Directory::new(path.parent().unwrap_or(&dir.default), subdir);
        let path = canonical(&path).map_err(|e| e.to_string())?;
        if self.active.contains(&path) {
            return Err("the module includes itself".into());
        }
        self.children.push(Location {
            path,
            directory,
            edition: self.edition,
            shadows_tokio: self.shadows_tokio,
        });
        Ok(())
    }
}

pub(super) fn read(path: &Path) -> Result<String, Error> {
    let metadata =
        fs::metadata(path).map_err(|e| Error::Input(format!("cannot read Rust source: {e}")))?;
    if !metadata.is_file() || metadata.len() > guard::MAX_BYTES as u64 {
        return Err(Error::Input(
            "expected a regular Rust source file of at most 2 MiB".into(),
        ));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| Error::Input(format!("cannot read Rust source: {e}")))?;
    guard::source(&text)?;
    Ok(text)
}

/// Collect paths before executing any code, so even a timeout in the first
/// file leaves an inventory. Use an explicit stack across source files.
pub(super) fn collect(
    roots: Vec<Root>,
    start: Instant,
    timeout: Duration,
) -> Result<Vec<Source>, Error> {
    enum Step {
        Enter(Location),
        Leave(PathBuf),
    }
    let mut pending = Vec::new();
    for Root {
        path,
        edition,
        shadows_tokio,
    } in roots.into_iter().rev()
    {
        let directory = Directory::new(path.parent().unwrap_or(Path::new(".")), None);
        let path = canonical(&path).unwrap_or(path);
        pending.push(Step::Enter(Location {
            path,
            directory,
            edition,
            shadows_tokio,
        }));
    }
    let mut active = HashSet::new();
    let mut visited = HashSet::new();
    let mut indices = HashMap::new();
    let mut files = Vec::new();
    while let Some(step) = pending.pop() {
        let Location {
            path,
            directory,
            edition,
            shadows_tokio,
        } = match step {
            Step::Leave(path) => {
                active.remove(&path);
                continue;
            }
            Step::Enter(location) => location,
        };
        let index = *indices.entry(path.clone()).or_insert_with(|| {
            let text = if start.elapsed() < timeout {
                read(&path)
            } else {
                Err(Error::Timeout("discovery"))
            };
            files.push(Source {
                path: path.clone(),
                edition,
                text,
                modules: Modules::default(),
                test_only: false,
            });
            files.len() - 1
        });
        let source = &mut files[index];
        if source.edition != edition {
            return Err(Error::Input(format!(
                "{} has more than one Rust edition",
                path.display()
            )));
        }
        // A file can be shared by packages with different dependencies.
        // Propagate the restriction through every module of either package.
        source.modules.shadows_tokio |= shadows_tokio;
        if !visited.insert((index, directory.clone(), shadows_tokio)) {
            continue;
        }
        let Ok(text) = &source.text else { continue };
        let file = match syn::parse_file(text) {
            Ok(file) => file,
            Err(error) => {
                source.text = Err(error.into());
                continue;
            }
        };
        if test_only(&file.attrs) {
            source.test_only = true;
            continue;
        }
        if file
            .attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
        {
            // The analyzer will reject the file. Do not run its children.
            continue;
        }
        active.insert(path.clone());
        pending.push(Step::Leave(path));
        let mut search = Search {
            active: &active,
            children: Vec::new(),
            edition,
            shadows_tokio,
        };
        let offset = text.len() - text.trim_start_matches('\u{feff}').len();
        for (i, item) in file.items.iter().enumerate() {
            if let Item::Mod(module) = item {
                let start = module.span().byte_range().start + offset;
                let reasons = source.modules.declarations.entry(start).or_default();
                if let Err(reason) = search.follow(module, &directory) {
                    reasons.push(reason);
                }
                source.modules.module_items.insert(i);
            }
        }
        pending.extend(search.children.into_iter().rev().map(Step::Enter));
    }
    files.retain(|source| !source.test_only);
    Ok(files)
}
