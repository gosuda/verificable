use crate::{
    Error, Report, Scan, Selected,
    input::Input,
    process::{Clock, Runner},
    proof,
};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(unix)]
mod tactics;

const LOCK: &str = include_str!("../lean/input.lock");
const MANIFEST: &str = include_str!("../lean/lake-manifest.json");
const HAX_REV: &str = "commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39";
const LEAN_REV: &str = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9";

macro_rules! sources {
    ($($path:literal),+ $(,)?) => {
        &[$(($path, include_str!(concat!("../lean/", $path)))),+]
    };
}

const TACTICS: &[(&str, &str)] = sources!(
    "Vermilion/Metadata.lean",
    "Vermilion/Obligations.lean",
    "Vermilion/Prelude.lean",
    "Vermilion/Types.lean",
    "Vermilion/Vstd/Bytes.lean",
    "Vermilion/Vstd/Map.lean",
    "Vermilion/Vstd/Multiset.lean",
    "Vermilion/Vstd/Rotate.lean",
    "Vermilion/Vstd/Seq.lean",
    "Vermilion/Vstd/SeqLib.lean",
    "Vermilion/Vstd/Set.lean",
    "Vermilion/Vstd/Wrapping.lean",
);

// The pinned Charon represents integer arithmetic as, for example,
// {"BinaryOp":[{"Add":"Panic"}, ...]}. With checks disabled this becomes
// {"Add":"Wrap"} and Aeneas produces a different Lean program. Inspect
// structured operations, never user-provided identifiers or comments.
fn checked_binary_op(op: &Value) -> bool {
    match op {
        Value::String(name) => matches!(name.as_str(), "Eq" | "Ne" | "Lt" | "Le" | "Gt" | "Ge"),
        Value::Object(mode) if mode.len() == 1 => ["Add", "Sub", "Mul", "Div", "Rem"]
            .iter()
            .any(|&key| mode.get(key).is_some_and(|value| value == "Panic")),
        _ => false,
    }
}

fn checked_operations(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().all(checked_operations),
        Value::Object(fields) => {
            if let Some(binary) = fields.get("BinaryOp")
                && !matches!(binary.as_array().map(Vec::as_slice),
                    Some([op, _, _]) if checked_binary_op(op))
            {
                return false;
            }
            fields.values().all(checked_operations)
        }
        _ => true,
    }
}

fn check_llbc(bytes: &[u8]) -> Result<(), Error> {
    let llbc: Value = serde_json::from_slice(bytes)
        .map_err(|_| Error::Evidence("invalid hax LLBC extraction".into()))?;
    let krate = &llbc["translated"];
    if llbc["has_errors"] != false
        || krate["crate_name"] != "subject"
        || krate["runtime_checks"]["overflow_checks"] != true
        || !krate["fun_decls"].as_array().is_some_and(|functions| {
            functions.iter().any(|item| {
                item["item_meta"]["is_local"] == true && item["body"]["Structured"].is_object()
            }) && functions
                .iter()
                .all(|item| checked_operations(&item["body"]))
        })
    {
        return Err(Error::Evidence(
            "hax extraction does not establish checked integer arithmetic (overflow-checks=true)"
                .into(),
        ));
    }
    Ok(())
}

fn extract(runner: &Runner<'_>, source: &str, excludes_debug: bool) -> Result<PathBuf, Error> {
    let root = runner.dir;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), source)?;
    fs::write(root.join("Cargo.toml"), include_str!("../lean/input.toml"))?;
    fs::write(root.join("Cargo.lock"), LOCK)?;
    // hax ships Lean backends for Linux and macOS. Never silently forward
    // source files to a different installation or treat a scan as a proof.
    if cfg!(windows) {
        runner.remaining("hax")?;
        return Err(Error::Evidence(format!(
            "hax proofs require Linux in WSL on Windows. In WSL, run \
             cargo install --locked --version ={} verificable, then cargo verificable doctor, \
             install missing proof tools and rerun the check there",
            env!("CARGO_PKG_VERSION")
        )));
    }
    let version = runner.run(root, "hax", "cargo", &["hax", "--version"])?;
    // A crates.io build doesn't carry a git checkout and reports commit=unknown.
    if !version.lines().any(|l| l == "version=0.5.1")
        || !version
            .lines()
            .any(|l| l == HAX_REV || l == "commit=unknown")
    {
        return Err(Error::Evidence("install cargo-hax 0.5.1".into()));
    }
    runner.run(root, "check", "cargo", &["check", "--locked"])?;
    let mut args = vec!["hax", "into", "lean"];
    if excludes_debug {
        // The pinned Aeneas fails on derived formatters. Keep the exact data
        // declarations, and exclude only these unused generated Debug impls.
        args.push("--charon-args=--exclude 'crate::{impl core::fmt::Debug for _}'");
    }
    runner.run(root, "extract", "cargo", &args)?;
    let lean = root.join("proofs/lean");
    if fs::read_to_string(root.join("Cargo.lock"))? != LOCK
        || fs::read_to_string(root.join("src/lib.rs"))? != source
        || fs::read_to_string(lean.join("lean-toolchain"))?.trim() != "leanprover/lean4:v4.36.0"
        || !lean.join("llbc/subject.llbc").is_file()
    {
        return Err(Error::Evidence("inconsistent hax extraction".into()));
    }
    check_llbc(&fs::read(lean.join("llbc/subject.llbc"))?)?;
    Ok(lean)
}

/// Materialize only the pinned Lean sources. No prebuilt subject, proofs or
/// audit results are included in the crate or reused between calls.
fn prepare(lean: &Path, input: &Input<'_>, selected: &[Selected]) -> Result<(), Error> {
    let mut lake = fs::read_to_string(lean.join("lakefile.toml"))?;
    if !lake.contains("rev = \"build-cfd79c8\"") || !lake.contains("rev = \"v0.3.46\"") {
        return Err(Error::Evidence(
            "unexpected Aeneas or hax-lean revision".into(),
        ));
    }
    lake.push_str("\n[[lean_lib]]\nname = \"Vermilion\"\n\n[[lean_lib]]\nname = \"Audit\"\n");
    fs::write(lean.join("lakefile.toml"), lake)?;
    fs::write(lean.join("lake-manifest.json"), MANIFEST)?;
    fs::create_dir_all(lean.join("Vermilion/Vstd"))?;
    fs::write(lean.join("Audit.lean"), include_str!("../lean/Audit.lean"))?;
    fs::write(
        lean.join("Diagnostics.lean"),
        include_str!("../lean/Diagnostics.lean"),
    )?;
    for (path, contents) in TACTICS {
        fs::write(lean.join(path), contents)?;
    }
    let extraction = lean.join("Subject/Extraction");
    let template = fs::read_to_string(extraction.join("ProofObligations.lean"))?;
    let (script, audit) =
        proof::scripts_for(&input.targets, &template, selected, &input.direct_calls)?;
    fs::write(lean.join("Check.lean"), audit)?;
    fs::write(lean.join("VerificableProof.lean"), script)?;
    Ok(())
}

// Release by closing the last descriptor. File::unlock would also revoke
// a worker's inherited lock. If a worker leaves the group and closes its
// copy, wait for it to exit or use a fresh absolute XDG_CACHE_HOME.
struct LakeLock {
    file: File,
    #[cfg(unix)]
    cache: PathBuf,
}

// These keys partition a trusted local cache. Lake still checks its own
// dependency graph and module traces on every build, including warm runs.
fn partition(inputs: impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    inputs.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn cache_dir(reuse: bool, xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    if !reuse || !cfg!(unix) {
        return None;
    }
    let base = xdg
        .filter(|p| p.is_absolute())
        .or_else(|| home.filter(|p| p.is_absolute()).map(|p| p.join(".cache")))?;
    let key = partition((
        env::consts::OS,
        env::consts::ARCH,
        // Aeneas enables native precompilation when CI is unset.
        env::var_os("CI").is_some(),
        LEAN_REV,
        HAX_REV,
        MANIFEST,
    ));
    Some(base.join("verificable").join(format!("lake-v1-{key}")))
}

// Hold the lock on the shared packages through proof replay.
fn link_packages(
    runner: &Runner<'_, impl Clock>,
    lean: &Path,
    cache: &Path,
) -> Result<LakeLock, Error> {
    const STAGE: &str = "Lean dependency lock";
    let mut directories = fs::DirBuilder::new();
    directories.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directories.mode(0o700);
    }
    directories.create(cache)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(cache.join("lock"))?;
    loop {
        runner.remaining(STAGE)?;
        match file.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => runner.pause(STAGE, Duration::from_millis(100))?,
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    runner.remaining(STAGE)?;
    let lake = lean.join(".lake");
    fs::create_dir(&lake)?;
    #[cfg(unix)]
    {
        let packages = cache.join("packages");
        directories.create(&packages)?;
        std::os::unix::fs::symlink(packages.canonicalize()?, lake.join("packages"))?;
    }
    Ok(LakeLock {
        file,
        #[cfg(unix)]
        cache: cache.to_owned(),
    })
}

// Never delete a lock or retry against another graph on the user's behalf.
fn cache_help(shared: bool, error: Error) -> Error {
    if !shared {
        return error;
    }
    const HELP: &str = "\nIf the shared Lake cache is damaged, retry with --no-cache or a fresh absolute XDG_CACHE_HOME. Do not delete the lock file.";
    match error {
        Error::Io(e) => Error::Io(std::io::Error::new(e.kind(), format!("{e}{HELP}"))),
        Error::Tool {
            stage,
            status,
            diagnostic,
        } => Error::Tool {
            stage,
            status,
            diagnostic: diagnostic + HELP,
        },
        Error::Evidence(reason) => Error::Evidence(reason + HELP),
        other => other,
    }
}

fn build_dependencies(
    runner: &Runner<'_>,
    lean: &Path,
    cache: Option<&Path>,
) -> Result<Option<LakeLock>, Error> {
    let lock = cache
        .map(|path| link_packages(runner, lean, path))
        .transpose()?;
    let mut args = vec!["exe", "cache", "get"];
    args.extend(include_str!("../lean/mathlib-modules").split_whitespace());
    let writer_lock = lock.as_ref().map(|guard| &guard.file);
    runner.run_with_lock(lean, "mathlib", "lake", &args, writer_lock)?;
    #[cfg(unix)]
    let pending = match &lock {
        Some(guard) => guard.link_tactics(runner, lean)?,
        None => None,
    };
    runner.run_with_lock(
        lean,
        "build",
        "lake",
        &[
            "build",
            "Subject.Extraction",
            "Vermilion.Obligations",
            "Audit",
        ],
        writer_lock,
    )?;
    if fs::read_to_string(lean.join("lake-manifest.json"))? != MANIFEST {
        return Err(Error::Evidence(
            "Lake changed the pinned dependency graph".into(),
        ));
    }
    #[cfg(unix)]
    if let Some(new) = pending {
        new.record(runner)?;
    }
    Ok(lock)
}

pub(crate) fn verify(
    runner: &Runner<'_>,
    input: &Input<'_>,
    reuse: bool,
    scope: Option<&Scan>,
) -> Result<Report, Error> {
    let selected: &[Selected] = scope.map_or(&[], |scan| &scan.targets);
    let lean = extract(
        runner,
        &input.source,
        scope.is_some_and(|s| s.excludes_debug),
    )?;
    prepare(&lean, input, selected)?;
    let version = runner.run(&lean, "lean", "lean", &["--githash"])?;
    if !version.lines().any(|line| line == LEAN_REV) {
        return Err(Error::Evidence("expected Lean 4.36.0".into()));
    }
    let cache = cache_dir(
        reuse,
        env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        env::var_os("HOME").map(PathBuf::from),
    );
    if runner.verbose {
        match &cache {
            Some(path) => eprintln!("[cache] shared Lake dependencies in {}", path.display()),
            None => eprintln!("[cache] workspace-local Lake dependencies"),
        }
    }
    // The same shared objects remain in use through diagnostics, audit and replay.
    verify_lean(runner, &lean, input, selected, cache.as_deref())
        .map_err(|error| cache_help(cache.is_some(), error))
}

fn verify_lean(
    runner: &Runner<'_>,
    lean: &Path,
    input: &Input<'_>,
    selected: &[Selected],
    cache: Option<&Path>,
) -> Result<Report, Error> {
    let guard = build_dependencies(runner, lean, cache)?;
    let lock = guard.as_ref().map(|guard| &guard.file);
    let result = runner.run_with_lock(
        lean,
        "messages",
        "lake",
        &[
            "env",
            "lean",
            "--json",
            "-DwarningAsError=true",
            "-o",
            ".lake/build/lib/lean/VerificableProof.olean",
            "VerificableProof.lean",
        ],
        lock,
    );
    // Audit in a second process. Lean recovers from an open proof by inserting
    // sorryAx, so an in-process audit would generate spurious secondary errors.
    let failed = match result {
        Ok(_) => None,
        Err(Error::Tool { status, .. }) if status.code() == Some(1) => Some(status),
        Err(error) => return Err(error),
    };
    if runner.dir.join("messages.log").metadata()?.len() > 4 * 1024 * 1024 {
        return Err(Error::Evidence("oversized proof transcript".into()));
    }
    let log = runner.run(
        lean,
        "prove",
        "lean",
        &["--run", "Diagnostics.lean", "../../messages.log"],
    )?;
    match (failed, log.lines().last()) {
        (Some(_), Some("DIAGNOSTICS OPEN")) => return Err(Error::OpenGoals { diagnostic: log }),
        (Some(status), _) => {
            return Err(Error::Tool {
                stage: "prove",
                status,
                diagnostic: log,
            });
        }
        (None, Some("DIAGNOSTICS CLEAN")) => {}
        _ => return Err(Error::Evidence("inconsistent proof diagnostics".into())),
    }
    let audit = runner.run_with_lock(
        lean,
        "audit",
        "lake",
        &["env", "lean", "-DwarningAsError=true", "Check.lean"],
        lock,
    )?;
    proof::check_calls(selected, &audit, &input.direct_calls)?;
    let audited = proof::checked(input.mode, &input.targets, &log, &audit)?;
    let replay = runner.run_with_lock(
        lean,
        "replay",
        "lake",
        &["env", "leanchecker", "-v", "VerificableProof"],
        lock,
    );
    audited.replayed(replay)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extraction_requires_checked_arithmetic_in_metadata_and_function_bodies() {
        let mut llbc = json!({
            "has_errors": false,
            "translated": {
                "crate_name": "subject",
                "runtime_checks": { "overflow_checks": true },
                "fun_decls": [null, {
                    "item_meta": { "is_local": true, "name": "wrapping_add" },
                    "body": { "Structured": { "body": [
                        { "BinaryOp": ["Lt", {}, {}] },
                        { "Assign": [{}, { "BinaryOp": [{"Add": "Panic"}, {}, {}] }] }
                    ] }}
                }]
            }
        });
        let check = |value: &Value| check_llbc(&serde_json::to_vec(value).unwrap());
        check(&llbc).unwrap();
        for flag in [json!(false), Value::Null] {
            llbc["translated"]["runtime_checks"]["overflow_checks"] = flag;
            assert!(matches!(check(&llbc), Err(Error::Evidence(_))));
        }
        llbc["translated"]["runtime_checks"]["overflow_checks"] = json!(true);
        let op = "/translated/fun_decls/1/body/Structured/body/1/Assign/1/BinaryOp/0";
        for name in ["Add", "Sub", "Mul", "Div", "Rem"] {
            *llbc.pointer_mut(op).unwrap() = json!({(name): "Panic"});
            check(&llbc).unwrap();
            *llbc.pointer_mut(op).unwrap() = json!({(name): "Wrap"});
            assert!(matches!(check(&llbc), Err(Error::Evidence(_))));
        }
        *llbc.pointer_mut(op).unwrap() = json!("Add");
        assert!(matches!(check(&llbc), Err(Error::Evidence(_))));
        llbc["translated"]["fun_decls"] = json!([]);
        assert!(matches!(check(&llbc), Err(Error::Evidence(_))));
        assert!(matches!(check_llbc(b"{"), Err(Error::Evidence(_))));
    }

    #[cfg(unix)]
    #[test]
    fn cache_advice_preserves_late_failures_and_never_labels_open_goals() {
        use std::{os::unix::process::ExitStatusExt, process::ExitStatus};

        for stage in ["messages", "prove", "audit", "replay"] {
            let failure = || Error::Tool {
                stage,
                status: ExitStatus::from_raw(139 << 8),
                diagnostic: "original transcript".into(),
            };
            let Error::Tool {
                stage: seen,
                status,
                diagnostic,
            } = cache_help(true, failure())
            else {
                panic!("cache advice changed the tool error");
            };
            assert_eq!(seen, stage);
            assert_eq!(status.code(), Some(139));
            assert!(diagnostic.starts_with("original transcript\n"));
            assert_eq!(diagnostic.matches("--no-cache").count(), 1);
            assert!(diagnostic.contains("XDG_CACHE_HOME"));
            assert_eq!(
                cache_help(false, failure()).to_string(),
                failure().to_string()
            );
        }
        let open = Error::OpenGoals {
            diagnostic: "DIAGNOSTICS OPEN".into(),
        };
        assert!(
            matches!(cache_help(true, open), Error::OpenGoals { diagnostic } if diagnostic == "DIAGNOSTICS OPEN")
        );
        assert!(matches!(
            cache_help(true, Error::Timeout("replay")),
            Error::Timeout("replay")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn damaged_cache_advice_preserves_the_lock_and_timeout_errors() {
        let cache = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let lock = cache.path().join("lock");
        fs::write(&lock, b"not empty").unwrap();
        let runner = Runner::for_test(workspace.path());
        let result = build_dependencies(&runner, workspace.path(), Some(cache.path()))
            .map_err(|e| cache_help(true, e));
        let Err(Error::Io(err)) = result else {
            panic!("nonempty cache lock must be refused before running Lake");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("--no-cache"));
        assert!(err.to_string().contains("XDG_CACHE_HOME"));
        assert_eq!(fs::read(&lock).unwrap(), b"not empty");
        assert!(!workspace.path().join("mathlib.log").exists());
        assert!(matches!(
            cache_help(true, Error::Timeout("Lean dependency lock")),
            Error::Timeout("Lean dependency lock")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn reuse_requires_an_absolute_base_and_can_be_disabled() {
        let home = Some(PathBuf::from("/home/test"));
        let xdg = Some(PathBuf::from("/cache"));
        assert!(cache_dir(false, xdg.clone(), home.clone()).is_none());
        assert!(cache_dir(true, None, None).is_none());
        let shared = cache_dir(true, xdg, home.clone()).unwrap();
        assert!(shared.starts_with("/cache/verificable"));
        let fallback = cache_dir(true, Some("relative".into()), home).unwrap();
        assert!(fallback.starts_with("/home/test/.cache/verificable"));
        assert_eq!(shared.file_name(), fallback.file_name());
        assert_ne!(partition(TACTICS), partition(&TACTICS[1..]));
    }

    #[cfg(unix)]
    #[test]
    fn consecutive_workspaces_link_only_common_build_directories() {
        let cache = tempfile::tempdir().unwrap();
        let runner = Runner::for_test(cache.path());
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let shared = |workspace: &Path| {
            let guard = link_packages(&runner, workspace, cache.path()).unwrap();
            let pending = guard.link_tactics(&runner, workspace).unwrap();
            let lake = workspace.join(".lake");
            let lib = lake.join("build/lib/lean");
            for dir in [&lake, &lib, &lake.join("build/ir")] {
                assert!(!dir.is_symlink());
                assert!(
                    dir.canonicalize()
                        .unwrap()
                        .starts_with(workspace.canonicalize().unwrap())
                );
            }
            assert!(!lib.join("Subject").exists());
            assert!(!lib.join("Audit.olean").exists());
            assert!(!lib.join("VerificableProof.olean").exists());
            fs::create_dir(lib.join("Subject")).unwrap();
            if let Some(new) = pending {
                tactics::write_test_objects(&lib.join("Vermilion"));
                new.record(&runner).unwrap();
            }
            [
                lake.join("packages"),
                lib.join("Vermilion"),
                lake.join("build/ir/Vermilion"),
            ]
            .map(|link| {
                assert!(link.is_symlink());
                let resolved = link.canonicalize().unwrap();
                assert!(resolved.starts_with(cache.path().canonicalize().unwrap()));
                resolved
            })
        };
        assert_eq!(shared(first.path()), shared(second.path()));
    }

    #[test]
    fn lock_contention_uses_the_time_left_after_earlier_stages() {
        let cache = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let owner = Runner::simulated(Duration::from_secs(1));
        let lock = link_packages(&owner, first.path(), cache.path()).unwrap();
        let waiter = Runner::simulated(Duration::from_millis(150));
        waiter.start.sleep(Duration::from_millis(25));
        assert!(matches!(
            link_packages(&waiter, second.path(), cache.path()),
            Err(Error::Timeout("Lean dependency lock"))
        ));
        assert_eq!(waiter.start.elapsed(), waiter.timeout);
        assert!(!second.path().join(".lake").exists());

        // A free lock at the deadline must not let the expired run proceed.
        drop(lock);
        assert!(matches!(
            link_packages(&waiter, second.path(), cache.path()),
            Err(Error::Timeout("Lean dependency lock"))
        ));
        assert!(!second.path().join(".lake").exists());
    }

    #[test]
    fn setup_error_releases_the_os_lock_for_the_next_run() {
        let cache = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        fs::create_dir(first.path().join(".lake")).unwrap();
        let owner = Runner::simulated(Duration::from_secs(1));
        assert!(matches!(
            link_packages(&owner, first.path(), cache.path()),
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists
        ));
        let next = Runner::for_test(cache.path());
        let lock = link_packages(&next, second.path(), cache.path()).unwrap();
        let probe = File::options()
            .write(true)
            .open(cache.path().join("lock"))
            .unwrap();
        assert!(matches!(
            probe.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        // Model a duplicate that is still open while the owner exits.
        let other_handle = lock.file.try_clone().unwrap();
        drop(lock);
        #[cfg(unix)]
        assert!(matches!(
            probe.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(other_handle);
        let third = tempfile::tempdir().unwrap();
        link_packages(&next, third.path(), cache.path()).unwrap();
    }
}
