use crate::{
    Error, Report, Scan, Selected, dependencies, environment,
    input::Input,
    process::{Clock, Runner, cargo_home},
    proof,
    testing::Edition,
    tools,
    workspace::{private_directory, shared_cache},
};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(all(test, unix))]
mod closure;
#[cfg(all(test, unix))]
mod isolation;
mod minmax;
#[cfg(unix)]
mod tactics;

const LOCK: &str = include_str!("../lean/input.lock");
const MANIFEST: &str = include_str!("../lean/lake-manifest.json");
const MATHLIB_MODULES: &str = include_str!("../lean/mathlib-modules");
const HAX_REV: &str = "commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39";
const LEAN_REV: &str = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9";
// The toolchain and Cargo that hax 0.5.1 always uses to compile the subject.
pub(crate) const HAX_TOOLCHAIN: &str = "nightly-2026-11-25";
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const MACROS: [&str; 3] = ["hax-lib", "hax-lib-macros", "hax-lib-macros-types"];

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

// The supported Rust subset has no external calls. A core::num function such
// as wrapping_add, or an unchecked intrinsic, cannot come from the source.
// rustc itself adds only the intrinsics listed here. It lowers a checked x + 1
// to add_with_overflow. derive(PartialEq) on an enum compares discriminants and
// marks mismatched variants unreachable, which the Lean model treats as a panic.
fn foreign_arithmetic(item: &Value) -> bool {
    let name = &item["item_meta"]["name"];
    let ident = |i: usize| name[i]["Ident"][0].as_str();
    match (ident(0), ident(1)) {
        (Some("core"), Some("num")) => true,
        (Some("core"), Some("intrinsics")) => {
            name.as_array().map(Vec::len) != Some(3)
                || !matches!(
                    ident(2),
                    Some(
                        "add_with_overflow"
                            | "sub_with_overflow"
                            | "mul_with_overflow"
                            | "discriminant_value"
                            | "unreachable"
                    )
                )
        }
        _ => false,
    }
}

// Name an extracted function in a message, as in core::num::{impl}::wrapping_add.
fn extracted_name(item: &Value) -> String {
    let parts = item["item_meta"]["name"].as_array();
    let parts = parts.into_iter().flatten();
    let parts: Vec<_> = parts
        .map(|part| part["Ident"][0].as_str().unwrap_or("{impl}"))
        .collect();
    parts.join("::")
}

// A Cargo setting can replace a pinned dependency without changing
// Cargo.lock, for example with a paths override. Such settings don't reach
// this Cargo. Make sure that it used only the copies from checked archives.
// `local` lists the packages in the workspace itself: first the one at its
// root, then those in a directory of the same name.
pub(crate) fn check_dependencies(
    log: &str,
    root: &Path,
    local: &[&str],
    pinned: &[&str],
) -> Result<Value, Error> {
    let unconfirmed = |what: String| {
        Error::Evidence(format!(
            "{what}. Cargo must use the copies that Verificable unpacked from archives matching \
             the pinned Cargo.lock"
        ))
    };
    let mut documents = log.lines().filter(|line| line.starts_with('{'));
    let (Some(document), None) = (documents.next(), documents.next()) else {
        return Err(unconfirmed("cannot read cargo metadata".into()));
    };
    let metadata: Value =
        serde_json::from_str(document).map_err(|_| unconfirmed("invalid cargo metadata".into()))?;
    let vendor = root.join(dependencies::HOME).join("vendor");
    let unpacked = vendor.canonicalize().ok();
    let own = |name: &str, manifest: &Path| {
        let own = match local.iter().position(|own| *own == name) {
            Some(0) => root.join("Cargo.toml"),
            Some(_) => root.join(name).join("Cargo.toml"),
            None => return false,
        };
        // On Windows, Cargo prints paths without the \\?\ of a resolved root.
        let resolved = own.canonicalize().ok();
        own == manifest || resolved.is_some() && resolved == manifest.canonicalize().ok()
    };
    let mut names = Vec::new();
    for package in metadata["packages"].as_array().into_iter().flatten() {
        let (Some(name), Some(version), Some(manifest)) = (
            package["name"].as_str(),
            package["version"].as_str(),
            package["manifest_path"].as_str().map(Path::new),
        ) else {
            return Err(unconfirmed("incomplete cargo metadata".into()));
        };
        names.push(name);
        if package["source"].is_null() && own(name, manifest) {
            continue;
        }
        // cargo-home/vendor/<name>-<version>/Cargo.toml
        let archive = unpacked.as_ref().zip(manifest.canonicalize().ok());
        let archive = archive.is_some_and(|(unpacked, path)| {
            path.strip_prefix(unpacked).is_ok_and(|path| {
                path.components().count() == 2
                    && path.ends_with(format!("{name}-{version}/Cargo.toml"))
            })
        });
        if package["source"] != CRATES_IO || !archive {
            return Err(unconfirmed(format!(
                "cannot confirm the source of {name} {version} at {}",
                manifest.display()
            )));
        }
    }
    for name in local.iter().chain(pinned) {
        if names.iter().filter(|seen| *seen == name).count() != 1 {
            return Err(unconfirmed(format!("cargo metadata does not list {name}")));
        }
    }
    Ok(metadata)
}

fn check_llbc(bytes: &[u8]) -> Result<Value, Error> {
    let llbc: Value = serde_json::from_slice(bytes)
        .map_err(|_| Error::Evidence("invalid hax LLBC extraction".into()))?;
    let krate = &llbc["translated"];
    if llbc["has_errors"] != false
        || krate["crate_name"] != "subject"
        || krate["runtime_checks"]["overflow_checks"] != true
        || !krate["fun_decls"].as_array().is_some_and(|functions| {
            functions.iter().any(|item| {
                item["item_meta"]["is_local"] == true && item["body"]["Structured"].is_object()
            })
        })
    {
        return Err(Error::Evidence(
            "hax extraction does not establish checked integer arithmetic (overflow-checks=true)"
                .into(),
        ));
    }
    for item in krate["fun_decls"].as_array().into_iter().flatten() {
        let problem = if foreign_arithmetic(item) {
            "calls a function which the supported source cannot call"
        } else if !checked_operations(&item["body"]) {
            "has integer arithmetic without overflow checks"
        } else {
            continue;
        };
        return Err(Error::Evidence(format!(
            "hax extraction {problem}: `{}`. A compiler flag or a changed macro can cause this. \
             If you use neither, report the name as a Verificable bug",
            extracted_name(item)
        )));
    }
    Ok(llbc)
}

/// Change only the subject's edition. Preserve the pinned dependencies and
/// check both the manifest and the edition Cargo resolved for the library.
pub(crate) struct SubjectManifest {
    edition: Edition,
    text: String,
}

impl SubjectManifest {
    pub(crate) fn new(edition: Edition) -> Result<Self, Error> {
        match edition {
            Edition::Rust2021 | Edition::Rust2024 => {}
            Edition::Rust2018 => {
                return Err(Error::Input(
                    "Lean proofs support Rust 2021 and 2024. Rust 2018 is supported for tests only"
                        .into(),
                ));
            }
        }
        let (before, after) = include_str!("../lean/input.toml")
            .split_once("edition = \"2024\"")
            .ok_or_else(|| {
                Error::Evidence("missing edition in the pinned subject manifest".into())
            })?;
        Ok(Self {
            edition,
            text: format!("{before}edition = \"{edition}\"{after}"),
        })
    }

    fn confirm(&self, root: &Path, metadata: &Value) -> Result<(), Error> {
        let edition = self.edition.as_str();
        let consistent = metadata["packages"].as_array().is_some_and(|packages| {
            packages.iter().any(|package| {
                package["name"] == "subject"
                    && package["edition"] == edition
                    && matches!(package["targets"].as_array().map(Vec::as_slice),
                        Some([lib]) if lib["edition"] == edition)
            })
        });
        if !consistent || fs::read_to_string(root.join("Cargo.toml"))? != self.text {
            return Err(Error::Evidence(format!(
                "cannot confirm the subject manifest for Rust edition {edition}"
            )));
        }
        Ok(())
    }
}

/// What an extraction must use. Only tests use anything but the constants.
struct Pins<'a> {
    lock: &'a str,
    tools: &'a tools::Tools<'a>,
}

fn extract(
    runner: &Runner<'_>,
    source: &str,
    excludes_debug: bool,
    manifest: &SubjectManifest,
    Pins { lock, tools }: &Pins<'_>,
) -> Result<PathBuf, Error> {
    let root = runner.dir;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), source)?;
    fs::write(root.join("Cargo.toml"), &manifest.text)?;
    fs::write(root.join("Cargo.lock"), lock)?;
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
    let version = runner.run(root, "hax", "cargo-hax", &["hax", "--version"])?;
    // A crates.io build doesn't carry a git checkout and reports commit=unknown.
    if !version.lines().any(|l| l == "version=0.5.1")
        || !version
            .lines()
            .any(|l| l == HAX_REV || l == "commit=unknown")
    {
        return Err(Error::Evidence("install cargo-hax 0.5.1".into()));
    }
    dependencies::pin(runner, root, lock, cargo_home())?;
    runner.run(root, "check", "cargo", &["check", "--locked"])?;
    let mut args = vec!["hax", "into", "lean"];
    if excludes_debug {
        // The pinned Aeneas fails on derived formatters. Keep the exact data
        // declarations, and exclude only these unused generated Debug impls.
        args.push("--charon-args=--exclude 'crate::{impl core::fmt::Debug for _}'");
    }
    tools::check(runner, root, tools)?;
    let methods = minmax::Inventory::read(source)?;
    methods.seed(&root.join("proofs/lean"))?;
    runner.run(root, "extract", "cargo-hax", &args)?;
    // Ask the same Cargo, from the same directory with the same settings,
    // where it found each package. An unconfirmed answer is a failure.
    let metadata = runner.run(
        root,
        "dependencies",
        "rustup",
        &[
            "run",
            HAX_TOOLCHAIN,
            "cargo",
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            "host-tuple",
        ],
    )?;
    let metadata = check_dependencies(&metadata, root, &["subject"], &MACROS)?;
    manifest.confirm(root, &metadata)?;
    let lean = root.join("proofs/lean");
    if fs::read_to_string(root.join("Cargo.lock"))? != *lock
        || fs::read_to_string(root.join("src/lib.rs"))? != source
        || fs::read_to_string(lean.join("lean-toolchain"))?.trim() != "leanprover/lean4:v4.36.0"
        || !lean.join("llbc/subject.llbc").is_file()
    {
        return Err(Error::Evidence("inconsistent hax extraction".into()));
    }
    let llbc = check_llbc(&fs::read(lean.join("llbc/subject.llbc"))?)?;
    methods.confirm(&lean)?;
    methods.check(&llbc["translated"])?;
    Ok(lean)
}

// Keep the exact generated modules for this run. The kernel establishes
// their propositions. Also refuse a run that loses a module or replaces
// its expected definitions or audit commands while the tools are running.
struct Modules([(&'static str, String); 3]);

impl Modules {
    fn write(&self, lean: &Path) -> Result<(), Error> {
        for (name, code) in &self.0 {
            fs::write(lean.join(format!("{name}.lean")), code)?;
        }
        Ok(())
    }

    fn confirm(&self, lean: &Path) -> Result<(), Error> {
        for (name, code) in &self.0 {
            let source = lean.join(format!("{name}.lean"));
            let object = lean.join(format!(".lake/build/lib/lean/{name}.olean"));
            let object = object.symlink_metadata()?;
            if !object.is_file() || object.len() == 0 || fs::read(source)? != code.as_bytes() {
                return Err(Error::Evidence(format!("inconsistent proof module {name}")));
            }
        }
        Ok(())
    }
}

/// Materialize only the pinned Lean sources. No prebuilt subject, proofs or
/// audit results are included in the crate or reused between calls.
fn prepare(
    lean: &Path,
    original: &str,
    input: &Input<'_>,
    selected: &[Selected],
) -> Result<(Modules, Vec<String>), Error> {
    let mut lake = fs::read_to_string(lean.join("lakefile.toml"))?;
    if !lake.contains("rev = \"build-cfd79c8\"") || !lake.contains("rev = \"v0.3.46\"") {
        return Err(Error::Evidence(
            "unexpected Aeneas or hax-lean revision".into(),
        ));
    }
    lake.push_str("\n[[lean_lib]]\nname = \"Vermilion\"\n\n[[lean_lib]]\nname = \"Audit\"\n");
    for module in ["SpecAudit", "CorrespondenceAudit"] {
        lake.push_str(&format!("\n[[lean_lib]]\nname = \"{module}\"\n"));
    }
    fs::write(lean.join("lakefile.toml"), lake)?;
    fs::write(lean.join("lake-manifest.json"), MANIFEST)?;
    fs::create_dir_all(lean.join("Vermilion/Vstd"))?;
    for (path, code) in sources!("Audit.lean", "SpecAudit.lean", "CorrespondenceAudit.lean") {
        fs::write(lean.join(path), code)?;
    }
    fs::write(
        lean.join("Diagnostics.lean"),
        include_str!("../lean/Diagnostics.lean"),
    )?;
    for (path, contents) in TACTICS {
        fs::write(lean.join(path), contents)?;
    }
    let extraction = lean.join("Subject/Extraction");
    let template = fs::read_to_string(extraction.join("ProofObligations.lean"))?;
    let (script, mut audit) =
        proof::scripts_for(&input.targets, &template, selected, &input.direct_calls)?;
    let generated = crate::correspondence::generate(original, input, selected)?;
    audit.push_str(&generated.audit);
    let modules = Modules([
        ("Correspondence", generated.source),
        ("VerificableProof", script),
        ("Check", audit),
    ]);
    modules.write(lean)?;
    Ok((modules, generated.names))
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

fn cache_dir(reuse: bool, base: Result<PathBuf, Error>) -> Result<Option<PathBuf>, Error> {
    if !reuse || !cfg!(unix) {
        return Ok(None);
    }
    let key = partition((
        env::consts::OS,
        env::consts::ARCH,
        // Aeneas enables native precompilation when CI is unset.
        env::var_os("CI").is_some(),
        LEAN_REV,
        HAX_REV,
        MANIFEST,
    ));
    let name = format!("lake-v1-{key}");
    Ok(Some(base?.join("verificable").join(name)))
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
    args.extend(MATHLIB_MODULES.split_whitespace());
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
            "SpecAudit",
            "CorrespondenceAudit",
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
    original: &str,
    input: &Input<'_>,
    reuse: bool,
    scope: Option<&Scan>,
    manifest: &SubjectManifest,
) -> Result<Report, Error> {
    let selected: &[Selected] = scope.map_or(&[], |scan| &scan.targets);
    let lean = extract(
        runner,
        &input.source,
        scope.is_some_and(|s| s.excludes_debug),
        manifest,
        &Pins {
            lock: LOCK,
            tools: tools::official(env::consts::OS, env::consts::ARCH),
        },
    )?;
    let (modules, semantics) = prepare(&lean, original, input, selected)?;
    let version = runner.run(&lean, "lean", "lean", &["--githash"])?;
    if !version.lines().any(|line| line == LEAN_REV) {
        return Err(Error::Evidence("expected Lean 4.36.0".into()));
    }
    let cache = cache_dir(reuse, shared_cache())?;
    if let Some(path) = &cache {
        private_directory(path).map_err(|reason| {
            Error::Evidence(format!(
                "{reason}, so another user could change the Lean dependencies. Remove that \
                 permission, or use --no-cache"
            ))
        })?;
    }
    if runner.verbose {
        match &cache {
            Some(path) => eprintln!("[cache] shared Lake dependencies in {}", path.display()),
            None => eprintln!("[cache] workspace-local Lake dependencies"),
        }
    }
    let report = verify_lean(runner, &lean, input, selected, &semantics, cache.as_deref())?;
    modules.confirm(&lean)?;
    Ok(report)
}

// The same shared objects remain in use through diagnostics, audit and replay.
fn verify_lean(
    runner: &Runner<'_>,
    lean: &Path,
    input: &Input<'_>,
    selected: &[Selected],
    semantics: &[String],
    cache: Option<&Path>,
) -> Result<Report, Error> {
    build_and_prove(runner, lean, input, selected, semantics, cache)
        .map_err(|error| cache_help(cache.is_some(), error))
}

fn build_and_prove(
    runner: &Runner<'_>,
    lean: &Path,
    input: &Input<'_>,
    selected: &[Selected],
    semantics: &[String],
    cache: Option<&Path>,
) -> Result<Report, Error> {
    let guard = build_dependencies(runner, lean, cache)?;
    let lock = guard.as_ref().map(|guard| &guard.file);
    // The original-source theorems live in a fresh module, separate from
    // both the hax obligations and the shared tactic cache.
    let related = runner.run_with_lock(
        lean,
        "correspondence",
        "lake",
        &[
            "env",
            "lean",
            "-DwarningAsError=true",
            "-o",
            ".lake/build/lib/lean/Correspondence.olean",
            "Correspondence.lean",
        ],
        lock,
    )?;
    crate::correspondence::compiled(&input.targets, &related)?;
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
    let mut args = vec!["--run", "Diagnostics.lean", "../../messages.log"];
    args.extend_from_slice(proof::NATIVE_TACTICS);
    let log = runner.run(lean, "prove", "lean", &args)?;
    match (failed, log.lines().last()) {
        (Some(_), Some("DIAGNOSTICS OPEN")) => {
            return Err(proof::open_goals(lean, input, selected, log));
        }
        (Some(status), _) => {
            return Err(Error::Tool {
                stage: "prove",
                status,
                diagnostic: log + &environment::left_out(),
            });
        }
        (None, Some("DIAGNOSTICS CLEAN")) => {}
        _ => return Err(Error::Evidence("inconsistent proof diagnostics".into())),
    }
    let audit = runner.run_with_lock(
        lean,
        "audit",
        "lake",
        &[
            "env",
            "lean",
            "-DwarningAsError=true",
            "-o",
            ".lake/build/lib/lean/Check.olean",
            "Check.lean",
        ],
        lock,
    )?;
    crate::correspondence::semantics::audited(semantics, &audit)?;
    let audited = proof::checked_with_calls(
        input.mode,
        &input.targets,
        selected,
        &input.direct_calls,
        &log,
        &audit,
    )?;
    minmax::Inventory::read(&input.source)?.replay(lean, runner, lock)?;
    let replayed = runner.run_with_lock(
        lean,
        "correspondence-replay",
        "lake",
        &["env", "leanchecker", "-v", "Correspondence"],
        lock,
    )?;
    // Check contains the kernel theorem for the actual .spec assembly.
    // Replay the importing module separately from its dependency.
    let specs = runner.run_with_lock(
        lean,
        "spec-replay",
        "lake",
        &["env", "leanchecker", "-v", "Check"],
        lock,
    )?;
    let related = audited.correspondence_replayed(&replayed, &specs)?;
    let replay = runner.run_with_lock(
        lean,
        "replay",
        "lake",
        &["env", "leanchecker", "-v", "VerificableProof"],
        lock,
    );
    let report = related.replayed(replay)?;
    if crate::inspect::requested() {
        crate::inspect::Plan::new(input, selected, &report, &log, &audit)?
            .inspect(runner, lean, lock)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extraction_rejects_a_manifest_or_cargo_metadata_from_another_edition() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join("Cargo.toml");
        for (edition, other) in [
            (Edition::Rust2021, Edition::Rust2024),
            (Edition::Rust2024, Edition::Rust2021),
        ] {
            let manifest = SubjectManifest::new(edition).unwrap();
            fs::write(&path, &manifest.text).unwrap();
            let metadata = json!({"packages": [{
                "name": "subject", "edition": edition.as_str(),
                "targets": [{"edition": edition.as_str()}],
            }]});
            manifest.confirm(root, &metadata).unwrap();
            for field in ["/packages/0/edition", "/packages/0/targets/0/edition"] {
                for value in [json!(other.as_str()), Value::Null] {
                    let mut stale = metadata.clone();
                    *stale.pointer_mut(field).unwrap() = value;
                    assert!(matches!(
                        manifest.confirm(root, &stale),
                        Err(Error::Evidence(_))
                    ));
                }
            }
            let mut mixed = metadata.clone();
            mixed["packages"][0]["targets"]
                .as_array_mut()
                .unwrap()
                .push(json!({"edition": other.as_str()}));
            assert!(matches!(
                manifest.confirm(root, &mixed),
                Err(Error::Evidence(_))
            ));
            fs::write(&path, SubjectManifest::new(other).unwrap().text).unwrap();
            assert!(matches!(
                manifest.confirm(root, &metadata),
                Err(Error::Evidence(_))
            ));
        }
    }

    #[test]
    fn missing_modules_or_replaced_source_and_audit_scripts_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let lean = dir.path();
        let build = lean.join(".lake/build/lib/lean");
        fs::create_dir_all(&build).unwrap();
        let modules = Modules([
            ("Correspondence", "original source model".into()),
            ("VerificableProof", "proof script".into()),
            ("Check", "audit commands".into()),
        ]);
        modules.write(lean).unwrap();
        for (name, _) in &modules.0 {
            fs::write(build.join(format!("{name}.olean")), b"object").unwrap();
        }
        for (name, _) in &modules.0 {
            modules.confirm(lean).unwrap();
            let path = lean.join(format!("{name}.lean"));
            fs::write(path, "different definition").unwrap();
            assert!(matches!(modules.confirm(lean), Err(Error::Evidence(_))));
            modules.write(lean).unwrap();
            let object = build.join(format!("{name}.olean"));
            fs::remove_file(&object).unwrap();
            assert!(modules.confirm(lean).is_err());
            fs::write(&object, b"").unwrap();
            assert!(modules.confirm(lean).is_err());
            fs::write(object, b"object").unwrap();
        }
    }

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

    #[test]
    fn extraction_rejects_arithmetic_functions_the_source_cannot_call() {
        let name = |path: &[&str]| {
            let path: Vec<_> = path.iter().map(|s| json!({"Ident": [s, 0]})).collect();
            json!({ "item_meta": { "is_local": false, "name": path }, "body": "Opaque" })
        };
        let check = |item: Value| {
            let llbc = json!({
                "has_errors": false,
                "translated": {
                    "crate_name": "subject",
                    "runtime_checks": { "overflow_checks": true },
                    "fun_decls": [item, {
                        "item_meta": {
                            "is_local": true,
                            // A user's own function can have any of these names.
                            "name": [{"Ident": ["subject", 0]}, {"Ident": ["wrapping_add", 0]}]
                        },
                        "body": { "Structured": {} }
                    }]
                }
            });
            check_llbc(&serde_json::to_vec(&llbc).unwrap())
        };
        for path in [
            ["core", "intrinsics", "add_with_overflow"].as_slice(),
            &["core", "intrinsics", "sub_with_overflow"],
            &["core", "intrinsics", "mul_with_overflow"],
            // derive(PartialEq) on an enum, without and with fields.
            &["core", "intrinsics", "discriminant_value"],
            &["core", "intrinsics", "unreachable"],
            &[
                "core",
                "panicking",
                "panic_const",
                "panic_const_add_overflow",
            ],
            &["core", "clone", "Clone", "clone_from"],
        ] {
            check(name(path)).unwrap();
        }
        let mut method = name(&["core", "num", "", "wrapping_add"]);
        method["item_meta"]["name"][2] = json!({"Impl": {"Ty": {}}});
        for (item, expected) in [
            (method, "core::num::{impl}::wrapping_add"),
            (
                name(&["core", "num", "wrapping", "Wrapping"]),
                "core::num::wrapping::Wrapping",
            ),
            (
                name(&["core", "intrinsics", "wrapping_add"]),
                "core::intrinsics::wrapping_add",
            ),
            (
                name(&["core", "intrinsics", "unchecked_add"]),
                "core::intrinsics::unchecked_add",
            ),
            (
                name(&["core", "intrinsics", "discriminant_value", "nested"]),
                "core::intrinsics::discriminant_value::nested",
            ),
            (name(&["core", "intrinsics"]), "core::intrinsics"),
        ] {
            let error = check(item).unwrap_err().to_string();
            assert!(error.contains(&format!("`{expected}`")), "{error}");
        }
    }

    // The copies that Verificable itself unpacked.
    fn vendor(root: &Path) -> impl Fn(&str, &str) -> Value + use<> {
        let source = root.join("cargo-home/vendor");
        move |name: &str, version: &str| {
            let manifest = source.join(format!("{name}-{version}/Cargo.toml"));
            fs::create_dir_all(manifest.parent().unwrap()).unwrap();
            fs::write(&manifest, "").unwrap();
            json!({
                "name": name, "version": version, "source": CRATES_IO, "manifest_path": manifest,
            })
        }
    }

    #[test]
    fn dependencies_must_come_from_archives_checked_against_the_lock() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let unpacked = vendor(&root);
        let good = vec![
            json!({
                "name": "subject", "version": "0.0.0", "source": null,
                "manifest_path": root.join("Cargo.toml"),
            }),
            unpacked("hax-lib", "0.5.1"),
            unpacked("hax-lib-macros", "0.5.1"),
            unpacked("hax-lib-macros-types", "0.5.1"),
            unpacked("syn", "2.0.119"),
        ];
        let check = |packages: &[Value]| {
            let log = format!("warning: from Cargo\n{}\n", json!({ "packages": packages }));
            check_dependencies(&log, &root, &["subject"], &MACROS)
        };
        check(&good).unwrap();

        let copy = temp.path().join("copy/hax-lib-macros-0.5.1/Cargo.toml");
        // Cargo unpacks archives here without comparing them with the lock.
        let registry = root.join("cargo-home/registry/src/index/hax-lib-macros-0.5.1/Cargo.toml");
        let nested = root.join("cargo-home/vendor/a/hax-lib-macros-0.5.1/Cargo.toml");
        for path in [&copy, &registry, &nested] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let missing = root.join("cargo-home/vendor/hax-lib-macros-0.5.2/Cargo.toml");
        for (field, value) in [
            // A paths override and a copy that still claims to be crates.io.
            ("source", Value::Null),
            ("source", json!("registry+https://example.invalid/index")),
            ("source", json!("git+https://example.invalid/hax#0123")),
            ("manifest_path", json!(copy)),
            ("manifest_path", json!(registry)),
            ("manifest_path", json!(nested)),
            ("manifest_path", json!(missing)),
            ("manifest_path", good[1]["manifest_path"].clone()),
            ("manifest_path", Value::Null),
            ("version", json!("0.5.0")),
            ("name", json!("subject")),
            ("name", json!("renamed")),
        ] {
            let mut packages = good.clone();
            packages[2][field] = value.clone();
            let Err(Error::Evidence(reason)) = check(&packages) else {
                panic!("accepted {field}={value}");
            };
            assert!(
                reason.contains("matching the pinned Cargo.lock"),
                "{reason}"
            );
        }
        for index in 0..4 {
            let mut packages = good.clone();
            packages.remove(index);
            assert!(matches!(check(&packages), Err(Error::Evidence(_))));
            packages = good.clone();
            packages.push(good[index].clone());
            assert!(matches!(check(&packages), Err(Error::Evidence(_))));
        }
        let document = json!({ "packages": good }).to_string();
        for log in [
            String::new(),
            "error: no metadata".into(),
            document[..document.len() - 1].into(),
            "{}".into(),
            format!("{document}\n{document}"),
        ] {
            let result = check_dependencies(&log, &root, &["subject"], &MACROS);
            assert!(matches!(result, Err(Error::Evidence(_))), "{log}");
        }
        let elsewhere = temp.path().join("elsewhere");
        let elsewhere = check_dependencies(&document, &elsewhere, &["subject"], &MACROS);
        assert!(matches!(elsewhere, Err(Error::Evidence(_))));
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
        let input = crate::input::parse("pub fn same(x: u8) -> u8 { x }").unwrap();
        let result = verify_lean(
            &runner,
            workspace.path(),
            &input,
            &[],
            &[],
            Some(cache.path()),
        );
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
        use crate::workspace::cache_home;

        let missing = || Err(Error::Evidence("no cache".into()));
        assert!(cache_dir(false, Ok("/cache".into())).unwrap().is_none());
        assert!(cache_dir(false, missing()).unwrap().is_none());
        assert!(cache_dir(true, missing()).is_err());
        let base = |xdg: &str| cache_home(Some(xdg), Some("/home/test")).unwrap();
        let dir = |xdg| cache_dir(true, Ok(base(xdg))).unwrap().unwrap();
        let (shared, fallback) = (dir("/cache"), dir("relative"));
        assert!(shared.starts_with("/cache/verificable"));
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
