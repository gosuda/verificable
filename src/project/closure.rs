//! Test-only comparison against a trusted, complete packet build.
//! The checksum detects changes after that build. It cannot vouch for the
//! original bytes, and no record or subject ever goes into the shared cache.
use super::{
    Clock, Error, HAX_REV, HAX_TOOLCHAIN, LEAN_REV, MANIFEST, MATHLIB_MODULES, Runner, TACTICS,
    cache_dir, link_packages, partition, private_directory, shared_cache,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const STAGE: &str = "Mathlib inventory";

#[derive(Deserialize)]
struct Closure {
    available: usize,
    selected: usize,
    smaller: Vec<String>,
    extra: Vec<String>,
    files: Vec<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    bytes: u64,
    digest: [u8; 32],
}

// Cache.Hashing supplies the list, so deleted files stay in the comparison.
// Read the content even when Lake's .hash and .trace still agree.
fn snapshot(runner: &Runner<'_, impl Clock>, files: &[PathBuf]) -> Result<Snapshot, Error> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0; 128 * 1024];
    for path in files {
        runner.remaining(STAGE)?;
        let stat = path.symlink_metadata()?;
        if !stat.is_file() || stat.len() == 0 || stat.nlink() != 1 {
            return Err(Error::Evidence(format!("invalid file {}", path.display())));
        }
        let name = path.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(stat.len().to_le_bytes());
        let mut input = File::open(path)?;
        let mut left = stat.len();
        while left > 0 {
            runner.remaining(STAGE)?;
            let n = left.min(buffer.len() as u64) as usize;
            input.read_exact(&mut buffer[..n])?;
            hash.update(&buffer[..n]);
            left -= n as u64;
        }
        bytes += stat.len();
    }
    runner.remaining(STAGE)?;
    Ok(Snapshot {
        bytes,
        digest: hash.finalize().into(),
    })
}

#[test]
#[ignore = "python3 -B ci/closure.py supplies a retained packet proof and the pinned cache probe"]
fn measure() {
    let workspace = PathBuf::from(env::var_os("VERIFICABLE_CLOSURE_WORKSPACE").unwrap());
    let probe = env::var("VERIFICABLE_CLOSURE_PROBE").unwrap();
    let trials: usize = env::var("VERIFICABLE_CLOSURE_TRIALS")
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=20).contains(&trials));
    let lean = workspace.join("proofs/lean");
    let hax = fs::read_to_string(workspace.join("hax.log")).unwrap();
    assert!(hax.lines().any(|line| line == "version=0.5.1"));
    // A crates.io build can report an unknown commit. Keep it in the results.
    let revision = hax
        .lines()
        .find(|line| line.starts_with("commit="))
        .unwrap();
    assert!(matches!(revision, HAX_REV | "commit=unknown"));
    let lean_log = fs::read_to_string(workspace.join("lean.log")).unwrap();
    assert!(lean_log.lines().any(|line| line == LEAN_REV));
    let base = shared_cache().unwrap();
    let cache = cache_dir(true, Ok(base.clone())).unwrap().unwrap();
    let packages = cache.join("packages").canonicalize().unwrap();
    let archives = base.join("mathlib").canonicalize().unwrap();
    for dir in [&workspace, &cache, &packages, &archives] {
        private_directory(dir).unwrap();
    }
    assert_eq!(
        lean.join(".lake/packages").canonicalize().unwrap(),
        packages
    );
    assert_eq!(
        fs::read(lean.join("lake-manifest.json")).unwrap(),
        MANIFEST.as_bytes()
    );
    assert!(cache.join("lock").is_file());
    let scratch = tempfile::tempdir_in(workspace.parent().unwrap()).unwrap();
    let mut runner = Runner::for_test(scratch.path());
    runner.timeout = Duration::from_secs(900);
    let lock = link_packages(&runner, runner.dir, &cache).unwrap();
    let run = |stage, args: &[&str]| {
        let start = Instant::now();
        runner
            .run_with_lock(&lean, stage, "lake", args, Some(&lock.file))
            .unwrap();
        start.elapsed().as_secs_f64()
    };

    let roots: Vec<_> = MATHLIB_MODULES.split_whitespace().collect();
    let mut args = vec!["env", "lean", "--run", &probe];
    args.extend_from_slice(&roots);
    let start = Instant::now();
    run("closure", &args);
    let raw = fs::read(runner.dir.join("closure.log")).unwrap();
    let mut index: Closure = serde_json::from_slice(&raw).expect("invalid Mathlib closure");
    // Mathlib mixes these package inputs into every module's cache hash.
    index.files.extend(
        ["lakefile.lean", "lean-toolchain", "lake-manifest.json"]
            .map(|file| packages.join("mathlib").join(file)),
    );
    index.files.sort();
    let mut outputs = Vec::new();
    let mut downloads = Vec::new();
    assert!(index.files.windows(2).all(|pair| pair[0] != pair[1]));
    for path in index.files {
        assert_eq!(path.canonicalize().unwrap(), path);
        if path.parent() == Some(archives.as_path()) {
            downloads.push(path);
        } else {
            assert!(path.starts_with(&packages));
            outputs.push(path);
        }
    }
    assert_eq!(downloads.len(), index.selected);
    assert!(index.selected >= roots.len() && index.selected <= index.available);
    assert!(!index.smaller.is_empty() && index.smaller.len() < roots.len());
    assert!(index.smaller.iter().all(|s| roots.contains(&s.as_str())));
    // One source, one trace, seven artifacts and their sidecars per module.
    let required = index.selected + index.extra.len();
    assert!(outputs.len() >= 16 * required + 3);
    assert_eq!(
        outputs
            .iter()
            .filter(|p| p.extension().is_some_and(|s| s == "lean"))
            .count(),
        required + 1 // Also count lakefile.lean.
    );
    let discover = start.elapsed().as_secs_f64();

    let start = Instant::now();
    let installed = snapshot(&runner, &outputs).unwrap();
    let compressed = snapshot(&runner, &downloads).unwrap();
    let first = start.elapsed().as_secs_f64();
    index.extra.sort();
    index.smaller.sort();
    println!(
        "CLOSURE {}",
        json!({
            "default_cache_modules": index.available, "pinned_roots": roots.len(),
            "smaller_roots": index.smaller, "downloaded_modules": index.selected,
            "required_modules": required,
            "locally_built_modules": index.extra, "installed_files": outputs.len(),
            "installed_bytes": installed.bytes, "archive_bytes": compressed.bytes,
            "discovery_s": discover, "initial_digest_s": first, "lean_pin": LEAN_REV,
            "hax_pin": HAX_REV, "hax_reported": revision, "hax_toolchain": HAX_TOOLCHAIN,
            "os": env::consts::OS, "arch": env::consts::ARCH, "ci": env::var_os("CI").is_some(),
        })
    );

    let get = |modules: &[&str]| {
        let mut args = vec!["exe", "cache", "get"];
        args.extend_from_slice(modules);
        let seconds = run("mathlib", &args);
        let log = fs::read_to_string(runner.dir.join("mathlib.log")).unwrap();
        assert!(log.lines().any(|line| line == "No files to download"));
        let expected = format!("Already decompressed {} file(s)", index.selected);
        assert!(log.lines().any(|line| line == expected));
        seconds
    };
    let compare = || {
        let start = Instant::now();
        assert_eq!(snapshot(&runner, &outputs).unwrap(), installed);
        let output_time = start.elapsed().as_secs_f64();
        assert_eq!(snapshot(&runner, &downloads).unwrap(), compressed);
        (output_time, start.elapsed().as_secs_f64())
    };
    let smaller: Vec<_> = index.smaller.iter().map(String::as_str).collect();
    for trial in 0..trials {
        // Rotate the order without trying to evict the host's page cache.
        let (regular, reduced, digest) = match trial % 3 {
            0 => (get(&roots), get(&smaller), compare()),
            1 => {
                let reduced = get(&smaller);
                let digest = compare();
                (get(&roots), reduced, digest)
            }
            _ => {
                let digest = compare();
                (get(&roots), get(&smaller), digest)
            }
        };
        println!(
            "CLOSURE {}",
            json!({
                "trial": trial + 1, "cache_get_s": regular, "smaller_cache_get_s": reduced,
                "indexed_installed_s": digest.0, "indexed_with_archives_s": digest.1,
            })
        );
    }
    compare();
}

#[test]
fn cache_partitions_follow_the_platform_pins_and_tactics() {
    let (os, arch, ci) = (
        env::consts::OS,
        env::consts::ARCH,
        env::var_os("CI").is_some(),
    );
    let (lean, hax, manifest) = (LEAN_REV, HAX_REV, MANIFEST);
    let current = (os, arch, ci, lean, hax, manifest);
    let base = tempfile::tempdir().unwrap();
    let cache = cache_dir(true, Ok(base.path().into())).unwrap().unwrap();
    assert_eq!(
        cache,
        base.path()
            .join("verificable")
            .join(format!("lake-v1-{}", partition(current)))
    );
    let variants = [
        ("other", arch, ci, lean, hax, manifest),
        (os, "other", ci, lean, hax, manifest),
        (os, arch, !ci, lean, hax, manifest),
        (os, arch, ci, "other", hax, manifest),
        (os, arch, ci, lean, "other", manifest),
        (os, arch, ci, lean, hax, "other"),
    ];
    assert!(
        variants
            .into_iter()
            .all(|variant| partition(variant) != partition(current))
    );

    // A tactic edit can reuse the package checkout but must miss its objects.
    let workspace = tempfile::tempdir().unwrap();
    let runner = Runner::for_test(workspace.path());
    let guard = link_packages(&runner, workspace.path(), &cache).unwrap();
    let mut edited = TACTICS.to_vec();
    edited[0].1 = "-- changed source";
    let old = cache.join(format!("vrml-v2-{}", partition(&edited)));
    fs::create_dir(&old).unwrap();
    assert!(
        guard
            .link_tactics(&runner, workspace.path())
            .unwrap()
            .is_some()
    );
    assert!(
        cache
            .join(format!("vrml-v2-{}", partition(TACTICS)))
            .is_dir()
    );
    assert_eq!(fs::read_dir(old).unwrap().count(), 0);
}

#[test]
fn changed_bytes_and_missing_transitive_files_invalidate_a_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let runner = Runner::for_test(root.path());
    let files = [
        "mathlib/0000000000000001.ltar",
        "mathlib/lake-manifest.json",
        "mathlib/Root.olean",
        "batteries/Child/Leaf.lean",
        "batteries/Child/Leaf.trace",
        "batteries/Child/Leaf.olean.private",
        "batteries/Child/Leaf.ir.sig.hash",
        "batteries/Child/Leaf.c",
    ]
    .map(|name| root.path().join(name));
    for path in &files {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"original").unwrap();
    }
    let before = snapshot(&runner, &files).unwrap();
    for path in &files {
        let modified = path.metadata().unwrap().modified().unwrap();
        fs::write(path, b"originaL").unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_ne!(snapshot(&runner, &files).unwrap(), before);
        fs::write(path, b"orig").unwrap();
        assert_ne!(snapshot(&runner, &files).unwrap(), before);
        fs::write(path, b"").unwrap();
        assert!(snapshot(&runner, &files).is_err());
        fs::remove_file(path).unwrap();
        assert!(snapshot(&runner, &files).is_err());
        fs::write(path, b"original").unwrap();
    }
    assert_eq!(snapshot(&runner, &files).unwrap(), before);
    let linked = root.path().join("linked");
    symlink(&files[0], &linked).unwrap();
    assert!(snapshot(&runner, &[linked]).is_err());
    fs::hard_link(&files[0], root.path().join("hardlink")).unwrap();
    assert!(snapshot(&runner, &files).is_err());
    assert!(matches!(
        snapshot(&Runner::simulated(Duration::ZERO), &files),
        Err(Error::Timeout(STAGE))
    ));
}

// Each child has its own PATH so no other test can start the stand-in.
#[test]
#[ignore = "interrupted_cache_get supplies the stand-in and a private cache"]
fn cache_get_child() {
    let root = PathBuf::from(env::var_os("VERIFICABLE_CACHE_FIXTURE").unwrap());
    assert_eq!(env::var_os("PATH").unwrap(), root.as_os_str());
    assert_eq!(env::var_os("HOME").unwrap(), root.as_os_str());
    let cache = root.join("graph");
    for shared in [Some(cache.as_path()), None] {
        let work = tempfile::tempdir_in(&root).unwrap();
        let mut runner = Runner::for_test(work.path());
        runner.timeout = Duration::from_secs(20);
        let result = super::build_dependencies(&runner, work.path(), shared);
        assert!(
            matches!(result, Err(Error::Tool { stage: "mathlib", status, .. }) if status.code() == Some(23))
        );
        assert_eq!(
            work.path().join(".lake/packages").is_symlink(),
            shared.is_some()
        );
        assert!(!work.path().join("build.log").exists());
        let log = fs::read_to_string(work.path().join("mathlib.log")).unwrap();
        assert!(
            log.split_whitespace().eq(["exe", "cache", "get"]
                .into_iter()
                .chain(MATHLIB_MODULES.split_whitespace()))
        );
    }
}

#[test]
fn interrupted_cache_get() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().canonicalize().unwrap();
    let cache = home.join("graph");
    let lake = home.join("lake");
    let archive = home.join("0000000000000001.ltar");
    let partial = archive.with_extension("ltar.part");
    // Only the first invocation stalls. A retry must invoke Lake again
    // and propagate its error with either a shared or a private graph.
    fs::write(
        &lake,
        r#"#!/bin/sh
echo "$@"
file="$HOME/0000000000000001.ltar.part"
if [ ! -e "$file" ]; then
    printf partial > "$file"
    exec /bin/sleep 30
fi
exit 23
"#,
    )
    .unwrap();
    fs::set_permissions(&lake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env::current_exe().unwrap());
    child
        .args(["--ignored", "--exact", "project::closure::cache_get_child"])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", &home)
        .env("VERIFICABLE_CACHE_FIXTURE", &home);
    let second = tempfile::tempdir_in(&home).unwrap();
    // The interrupted libtest never prints a summary. Keep its partial
    // header out of the parent suite that mutation and fault trials read.
    let mut owner = child.stdout(Stdio::null()).spawn().unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10)
        && fs::read(&partial).as_deref().ok() != Some(b"partial")
    {
        assert!(owner.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(10));
    }
    let lock = cache.join("lock");
    let inode = lock.metadata().map(|stat| stat.ino());
    let waiter = Runner::simulated(Duration::from_millis(200));
    let waiting = link_packages(&waiter, second.path(), &cache);
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert_eq!(fs::read(&partial).unwrap(), b"partial");
    assert!(matches!(
        waiting,
        Err(Error::Timeout("Lean dependency lock"))
    ));
    assert!(!second.path().join(".lake").exists());
    let next = Runner::for_test(second.path());
    assert!(snapshot(&next, &[archive]).is_err());
    let retry = child.stdout(Stdio::piped()).output().unwrap();
    assert!(retry.status.success(), "{retry:?}");
    assert_eq!(fs::read(partial).unwrap(), b"partial");
    assert_eq!(lock.metadata().unwrap().ino(), inode.unwrap());
}
