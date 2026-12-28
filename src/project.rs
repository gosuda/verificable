use crate::{
    Error, Report,
    input::Target,
    process::{Clock, Runner},
    proof,
};
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

const LOCK: &str = include_str!("../lean/input.lock");
const MANIFEST: &str = include_str!("../lean/lake-manifest.json");
const HAX_REV: &str = "commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39";
const LEAN_REV: &str = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9";

fn extract(runner: &Runner<'_>, source: &str) -> Result<PathBuf, Error> {
    let root = runner.dir;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), source)?;
    fs::write(root.join("Cargo.toml"), include_str!("../lean/input.toml"))?;
    fs::write(root.join("Cargo.lock"), LOCK)?;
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
    runner.run(root, "extract", "cargo", &["hax", "into", "lean"])?;
    let lean = root.join("proofs/lean");
    if fs::read_to_string(root.join("Cargo.lock"))? != LOCK
        || fs::read_to_string(root.join("src/lib.rs"))? != source
        || fs::read_to_string(lean.join("lean-toolchain"))?.trim() != "leanprover/lean4:v4.36.0"
        || !lean.join("llbc/subject.llbc").is_file()
    {
        return Err(Error::Evidence("inconsistent hax extraction".into()));
    }
    Ok(lean)
}

/// Materialize only the pinned Lean sources. No prebuilt subject, proofs or
/// audit results are included in the crate or reused between calls.
fn prepare(lean: &Path, targets: &[Target]) -> Result<(), Error> {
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
    macro_rules! modules {
        ($($path:literal),+ $(,)?) => {
            $(fs::write(lean.join($path), include_str!(concat!("../lean/", $path)))?;)+
        };
    }
    modules!(
        "Audit.lean",
        "Diagnostics.lean",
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
    let extraction = lean.join("Subject/Extraction");
    let template = fs::read_to_string(extraction.join("ProofObligations.lean"))?;
    let (script, audit) = proof::scripts(targets, &template)?;
    fs::write(lean.join("Check.lean"), audit)?;
    fs::write(lean.join("VerificableProof.lean"), script)?;
    Ok(())
}

struct LakeLock(File);

impl Drop for LakeLock {
    fn drop(&mut self) {
        // A concurrent process launch can temporarily duplicate the descriptor.
        // Release the lock here instead of waiting for the last copy to close.
        let _ = self.0.unlock();
    }
}

// Hold the lock on the shared packages through proof replay.
fn link_packages(
    runner: &Runner<'_, impl Clock>,
    lean: &Path,
    cache: &Path,
) -> Result<LakeLock, Error> {
    const STAGE: &str = "Lean dependency lock";
    let packages = cache.join("packages");
    fs::create_dir_all(&packages)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join("lock"))?;
    let lock = loop {
        runner.remaining(STAGE)?;
        match file.try_lock() {
            Ok(()) => break LakeLock(file),
            Err(fs::TryLockError::WouldBlock) => runner.pause(STAGE, Duration::from_millis(100))?,
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    };
    runner.remaining(STAGE)?;
    fs::create_dir(lean.join(".lake"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(packages.canonicalize()?, lean.join(".lake/packages"))?;
    Ok(lock)
}

// The root package, including all of its oleans, stays outside the cache.
fn dependencies(runner: &Runner<'_>, lean: &Path) -> Result<LakeLock, Error> {
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
        .unwrap_or_else(|| runner.dir.to_owned())
        .join("verificable/lean-4.36.0-hax-0.5.1");
    let lock = link_packages(runner, lean, &cache)?;
    let mut args = vec!["exe", "cache", "get"];
    args.extend(include_str!("../lean/mathlib-modules").split_whitespace());
    runner.run(lean, "mathlib", "lake", &args)?;
    runner.run(
        lean,
        "build",
        "lake",
        &[
            "build",
            "Subject.Extraction",
            "Vermilion.Obligations",
            "Audit",
        ],
    )?;
    if fs::read_to_string(lean.join("lake-manifest.json"))? != MANIFEST {
        return Err(Error::Evidence(
            "Lake changed the pinned dependency graph".into(),
        ));
    }
    Ok(lock)
}

pub(crate) fn verify(
    runner: &Runner<'_>,
    source: &str,
    targets: &[Target],
) -> Result<Report, Error> {
    let lean = extract(runner, source)?;
    prepare(&lean, targets)?;
    let version = runner.run(&lean, "lean", "lean", &["--githash"])?;
    if !version.lines().any(|line| line == LEAN_REV) {
        return Err(Error::Evidence("expected Lean 4.36.0".into()));
    }
    let _lock = dependencies(runner, &lean)?;
    let result = runner.run(
        &lean,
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
        &lean,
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
    let audit = runner.run(
        &lean,
        "audit",
        "lake",
        &["env", "lean", "-DwarningAsError=true", "Check.lean"],
    )?;
    let report = proof::checked(targets, &log, &audit)?;
    let replay = runner.run(
        &lean,
        "replay",
        "lake",
        &["env", "leanchecker", "-v", "VerificableProof"],
    )?;
    if !replay.lines().any(|l| l == "replaying VerificableProof") {
        return Err(Error::Evidence("missing Lean kernel replay".into()));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let next = Runner::simulated(Duration::from_secs(1));
        let lock = link_packages(&next, second.path(), cache.path()).unwrap();
        assert_eq!(next.start.elapsed(), Duration::ZERO);
        let probe = File::options()
            .write(true)
            .open(cache.path().join("lock"))
            .unwrap();
        assert!(matches!(
            probe.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        // Model a duplicate that is still open while the owner exits.
        let _other_handle = lock.0.try_clone().unwrap();
        drop(lock);
        probe.try_lock().unwrap();
    }
}
