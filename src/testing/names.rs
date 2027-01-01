//! Follow every name that the kept code uses to the real item, and refuse
//! what a test cannot control or what would remain for the next input. The
//! test program replaces std with [`shim`], so a use of these items that is
//! overlooked here does not compile there.
use super::{
    mentions::{Import, Mentions},
    types::{ATOMICS, Types},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt::Write as _,
};

/// Std macros that expand to nothing but calls of the function's own tokens.
pub(super) const MACROS: [&str; 39] = [
    "addr_of",
    "addr_of_mut",
    "asm",
    "assert",
    "assert_eq",
    "assert_matches",
    "assert_ne",
    "column",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_matches",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "is_aarch64_feature_detected",
    "is_x86_feature_detected",
    "line",
    "matches",
    "module_path",
    "offset_of",
    "panic",
    "pin",
    "print",
    "println",
    "ready",
    "stringify",
    "todo",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
    "compile_error",
];

/// The parts of std::sync with a replacement that controls the order.
const SYNC: [&str; 13] = [
    "Arc",
    "Weak",
    "Mutex",
    "MutexGuard",
    "RwLock",
    "RwLockReadGuard",
    "RwLockWriteGuard",
    "Condvar",
    "LockResult",
    "PoisonError",
    "TryLockError",
    "TryLockResult",
    "atomic",
];

/// The only parts of these modules that the test program contains.
const PARTS: [(&str, &[&str]); 5] = [
    (
        "thread",
        &[
            "Thread",
            "ThreadId",
            "available_parallelism",
            "current",
            "panicking",
            "sleep",
            "yield_now",
        ],
    ),
    ("fs", &[]),
    (
        "net",
        &[
            "AddrParseError",
            "IpAddr",
            "Ipv4Addr",
            "Ipv6Addr",
            "SocketAddr",
            "SocketAddrV4",
            "SocketAddrV6",
        ],
    ),
    (
        "process",
        &["ExitCode", "Termination", "abort", "exit", "id"],
    ),
    ("os", &["raw"]),
];

/// The crate that takes the place of std in the tested file.
pub(super) fn shim(tasks: bool) -> String {
    let mut out = String::from(
        "//! Takes the place of std in the tested file. Everything is the original\n\
         //! except what a test cannot control. Code that needs it does not compile.\n\
         #![allow(warnings)]\npub use ::std::*;\n",
    );
    for (module, parts) in PARTS {
        let parts = match (tasks, module) {
            (true, "thread") => String::new(),
            _ => parts.join(", "),
        };
        let _ = writeln!(
            out,
            "pub mod {module} {{ pub use ::std::{module}::{{{parts}}}; }}"
        );
    }
    if tasks {
        out.push_str("pub mod sync { pub use verificable_runtime::flavor::sync::*; }\n");
    }
    out
}

enum Verdict {
    Allowed,
    /// Present only in the pinned Tokio runtime for single calls.
    RealTokio,
    /// A module with items that are refused.
    Partly,
    Refused(String),
}

fn judge(path: &[String], tasks: bool) -> Verdict {
    let names: Vec<_> = path.iter().map(String::as_str).collect();
    let shown = path.join("::");
    let parts = |module: &str| PARTS.iter().find(|(name, _)| *name == module);
    let known = match names.as_slice() {
        ["std"] => return Verdict::Partly,
        ["std", "thread", _, ..] if tasks => false,
        [
            "std",
            "env",
            "set_current_dir" | "set_var" | "remove_var",
            ..,
        ]
        | ["std", "panic", "set_hook" | "take_hook" | "update_hook", ..] => {
            return Verdict::Refused(format!("uses {shown}, whose effect remains after an input"));
        }
        ["std", "env" | "panic"] => return Verdict::Partly,
        ["std", module] if parts(module).is_some() => return Verdict::Partly,
        ["std", module, name, ..] if parts(module).is_some() => {
            parts(module).is_some_and(|(_, parts)| parts.contains(name))
        }
        ["std", "sync"] if tasks => return Verdict::Partly,
        ["std", "sync", name, ..] if tasks => SYNC.contains(name),
        ["tokio"] | ["tokio", "sync" | "task"] => return Verdict::Partly,
        // Keep the original modeled mutex, including trait methods such as
        // Mutex::from and Mutex::default. Owned and blocking locks are
        // recognized below, including calls with method syntax.
        ["tokio", "sync", "Mutex", ..]
        | ["tokio", "sync", "MutexGuard"]
        | ["tokio", "task", "yield_now"] => true,
        ["tokio", "time", ..]
        | ["tokio", "sync", _, ..]
        | ["tokio", "spawn" | "select" | "join" | "try_join" | "pin"]
        | [
            "tokio",
            "task",
            "spawn" | "JoinHandle" | "JoinError" | "AbortHandle",
            ..,
        ] => {
            return Verdict::RealTokio;
        }
        ["tokio", ..] => {
            return Verdict::Refused(format!(
                "uses {shown}, which is outside the isolated Tokio runtime"
            ));
        }
        _ => true,
    };
    Verdict::Refused(match names.as_slice() {
        _ if known => return Verdict::Allowed,
        ["std", "thread", ..] => format!("uses {shown}, whose order cannot be controlled"),
        ["std", "fs" | "net" | "process" | "os", ..] => {
            format!(
                "uses {shown}, whose effects outside the arguments are not checked and remain after an input"
            )
        }
        _ => format!(
            "uses {shown}, which has no replacement that controls the order. Replaced are Arc, Mutex, RwLock, Condvar and atomic from std::sync, tokio::sync::Mutex and tokio::task::yield_now"
        ),
    })
}

type Targets = HashMap<String, Vec<Vec<String>>>;

/// Local names with every path that a `use` gives them.
pub(super) fn targets<'a>(imports: impl IntoIterator<Item = &'a Import>) -> Targets {
    let mut targets = Targets::new();
    for import in imports {
        if let Some(name) = &import.name {
            targets
                .entry(name.clone())
                .or_default()
                .push(import.path.clone());
        }
    }
    targets
}

fn external(name: &str) -> bool {
    matches!(name, "std" | "core" | "alloc" | "tokio")
}

/// Every item that this path can mean. One name can stand for a type, a
/// value and a macro at once, and an inner `use` only counts in its scope.
/// Both are ignored here, so the result can hold too many items.
pub(super) fn resolve(
    path: &[String],
    file: &Targets,
    inner: &Targets,
) -> Result<BTreeSet<Vec<String>>, String> {
    let mut found = BTreeSet::new();
    let mut seen = HashSet::new();
    let mut open = vec![path.to_vec()];
    // `module::alias::item`, where the module holds the `use`.
    let later = (1..path.len()).filter(|&i| inner.contains_key(&path[i]));
    open.extend(later.map(|i| path[i..].to_vec()));
    while let Some(mut path) = open.pop() {
        if path.len() > 1 && path[0] == "self" {
            path.remove(0);
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        if seen.len() > 64 {
            return Err(format!(
                "uses {}, which cannot be followed",
                path.join("::")
            ));
        }
        let targets = [file, inner]
            .into_iter()
            .filter_map(|targets| targets.get(&path[0]))
            .flatten();
        let mut last = true;
        for target in targets {
            let full = [target, &path[1..]].concat();
            // `use memchr::memchr` starts at the crate with that name.
            if target[0] == path[0] {
                found.insert(full);
            } else {
                open.push(full);
            }
            last = false;
        }
        if last || external(&path[0]) {
            found.insert(path);
        }
    }
    Ok(found
        .into_iter()
        .map(|mut path| {
            if matches!(path[0].as_str(), "core" | "alloc") {
                path[0] = "std".into();
            }
            path
        })
        .collect())
}

/// Whether a test program can hold this import even if nothing names it. A
/// trait is used through its methods.
pub(super) fn harmless(import: &Import, file: &Targets, tasks: bool) -> bool {
    let Ok(paths) = resolve(&import.path, file, &Targets::new()) else {
        return false;
    };
    paths.iter().all(|path| {
        path[0] == "std"
            && match judge(path, tasks) {
                Verdict::Allowed => true,
                Verdict::Partly => import.name.is_some(),
                Verdict::RealTokio | Verdict::Refused(_) => false,
            }
    })
}

/// How a path appears.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Code,
    /// A `use` of it, where a module alone is normal.
    Import,
    /// `use path::*`
    Glob,
}

struct Check<'a> {
    file: &'a Targets,
    inner: Targets,
    tasks: bool,
    behavior: bool,
    real_tokio: Option<String>,
}

impl Check<'_> {
    fn atomic(&self, types: &Types, ty: &syn::Type) -> bool {
        let syn::Type::Path(ty) = ty else {
            return false;
        };
        let names: Vec<_> = ty
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        let Ok(paths) = resolve(&names, self.file, &self.inner) else {
            return false;
        };
        paths.len() == 1
            && paths.iter().all(|path| match path.as_slice() {
                [a, b, c, name] if a == "std" && b == "sync" && c == "atomic" => {
                    ATOMICS.contains(&name.as_str())
                }
                // Glob imports can supply an unqualified atomic.
                [name] if !types.declared.contains(name) => ATOMICS.contains(&name.as_str()),
                _ => false,
            })
    }

    fn path(&mut self, path: &[String], place: Place) -> Result<(), String> {
        for path in resolve(path, self.file, &self.inner)? {
            if self.behavior
                && matches!(path.as_slice(), [root, module, name, ..] if root == "std" && (
                    (module == "any" && matches!(name.as_str(), "type_name" | "type_name_of_val"))
                    || (module == "panic" && name == "Location")
                ))
            {
                return Err(format!(
                    "uses {}, which can reveal the generated module or file name",
                    path.join("::")
                ));
            }
            match (judge(&path, self.tasks), place) {
                (Verdict::Allowed, _) | (Verdict::Partly, Place::Import) => {}
                (Verdict::RealTokio, _) => {
                    self.real_tokio.get_or_insert_with(|| path.join("::"));
                }
                (Verdict::Refused(reason), _) => return Err(reason),
                (Verdict::Partly, Place::Glob) => {
                    return Err(format!(
                        "uses {0}::*, which hides whether it uses something whose order or effects cannot be controlled. Name the items of {0} instead",
                        path.join("::")
                    ));
                }
                (Verdict::Partly, Place::Code) => {
                    return Err(format!(
                        "completes a path that starts with {} in a macro, which hides whether the order and the effects can be controlled",
                        path.join("::")
                    ));
                }
            }
        }
        Ok(())
    }

    fn macros(&mut self, code: &Mentions, own: &HashSet<String>) -> Result<(), String> {
        for path in &code.macros {
            let name = path.last().expect("a name");
            if own.contains(name) && path.len() == 1 {
                continue;
            }
            let targets = resolve(path, self.file, &self.inner)?;
            if self.behavior
                && targets.iter().any(|t| {
                    t.last()
                        .is_some_and(|n| matches!(n.as_str(), "file" | "module_path"))
                })
            {
                return Err(format!(
                    "calls {name}!, which depends on the generated module or file name"
                ));
            }
            let std = |path: &Vec<String>| {
                MACROS.contains(&path[path.len() - 1].as_str())
                    && (path.len() == 1 || path[0] == "std")
            };
            if targets.iter().all(std) {
                continue;
            }
            if targets.iter().all(|path| {
                path.len() == 2
                    && path[0] == "tokio"
                    && matches!(path[1].as_str(), "select" | "join" | "try_join" | "pin")
            }) {
                self.path(path, Place::Code)?;
                continue;
            }
            if targets.iter().any(|t| t[t.len() - 1] == "thread_local") {
                return Err(
                    "uses thread_local!, whose value would carry over from one input to the next"
                        .into(),
                );
            }
            let named = |names: &[&str]| names.contains(&name.as_str());
            if named(&["env", "option_env"]) {
                return Err(format!(
                    "calls {name}!, whose variable the build of the test program does not get"
                ));
            }
            if named(&["include", "include_str", "include_bytes"]) {
                return Err(format!(
                    "calls {name}!, whose file is not in the test program"
                ));
            }
            let shown = targets.last().map_or(name.clone(), |path| path.join("::"));
            return Err(format!(
                "calls {shown}!, which cannot be expanded here and could hide unsafe code, a thread, an .await or a lock"
            ));
        }
        Ok(())
    }
}

/// Check every path, even after finding an operation that needs real Tokio.
/// A successful check names the first such operation, if any.
pub(super) fn refuse(
    code: &Mentions,
    imports: &[Import],
    own: &HashSet<String>,
    types: &Types,
    tasks: bool,
    behavior: bool,
) -> Result<Option<String>, String> {
    if code.traits.conditional {
        return Err("depends on code selected by cfg".into());
    }
    if let Some(reason) = &code.unknown {
        return Err(reason.clone());
    }
    for declaration in &code.crates {
        let plain = matches!(
            declaration.as_str(),
            "extern crate alloc" | "extern crate core"
        );
        if tasks || !plain {
            return Err(format!(
                "uses `{declaration}`, which can bring in items that are not replaced or not in the test program"
            ));
        }
    }
    let mut check = Check {
        file: &types.imports,
        inner: targets(&code.imports),
        tasks,
        behavior,
        real_tokio: None,
    };
    if code.names.contains("tokio")
        && (code.traits.local_tokio
            || types.declared.contains("tokio")
            || [check.file, &check.inner].iter().any(|imports| {
                imports
                    .get("tokio")
                    .is_some_and(|paths| paths.iter().any(|path| path.as_slice() != ["tokio"]))
            }))
    {
        return Err("a local declaration or import shadows the Tokio crate".into());
    }
    // A lowercase root that nothing here declares is a crate.
    let known = |root: &str| {
        matches!(root, "std" | "core" | "alloc" | "self")
            || tasks && root == "tokio"
            || types.primitive(root)
            || types.declared.contains(root)
            || types.values.contains(root)
            || types.imports.contains_key(root)
            || check.inner.contains_key(root)
    };
    let imported = imports.iter().map(|import| &import.path[0]);
    let lower = |root: &&String| root.starts_with(|c: char| c.is_lowercase());
    for root in imported.chain(code.roots.iter().filter(lower)) {
        if matches!(root.as_str(), "crate" | "super") {
            return Err("depends on the enclosing crate, which is not in the test program".into());
        }
        if !known(root) {
            return Err(format!(
                "depends on `{root}`, which is not in the test program"
            ));
        }
    }
    // The replacement never times out. It does not have these methods, so a
    // use that this overlooks does not compile.
    let limited = ["wait_timeout", "wait_timeout_while", "wait_timeout_ms"];
    let limited = limited.iter().find(|name| code.called.contains(**name));
    let named = |import: &Import| import.path.iter().any(|name| name == "Condvar");
    if tasks
        && let Some(name) = limited
        && !code.functions.contains(*name)
        && (code.names.contains("Condvar") || imports.iter().any(named))
    {
        return Err(format!(
            "uses Condvar::{name}, whose time limit a test cannot control"
        ));
    }
    for (name, ty) in &code.statics {
        // Only the differential harness repeats calls to detect changing
        // atomic state. Keep the ordinary test and replay restrictions.
        if !ty
            .as_ref()
            .is_some_and(|ty| types.constant(ty) || behavior && check.atomic(types, ty))
        {
            return Err(format!(
                "uses the static {name}, whose value would carry over from one input to the next"
            ));
        }
    }
    check.macros(code, own)?;
    for path in &code.paths {
        check.path(path, Place::Code)?;
    }
    for import in imports.iter().chain(&code.imports) {
        let place = match import.name {
            Some(_) => Place::Import,
            None => Place::Glob,
        };
        check.path(&import.path, place)?;
    }
    for name in &code.loose {
        if types.imports.contains_key(name) || check.inner.contains_key(name) || external(name) {
            check.path(std::slice::from_ref(name), Place::Code)?;
        }
    }
    for name in [
        "blocking_lock",
        "lock_owned",
        "try_lock_owned",
        "blocking_lock_owned",
    ] {
        if code.names.contains("tokio") && code.names.contains(name) {
            check
                .real_tokio
                .get_or_insert_with(|| format!("tokio::sync::Mutex::{name}"));
        }
    }
    Ok(check.real_tokio)
}
