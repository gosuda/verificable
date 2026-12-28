//! Detect accidental damage to shared tactic objects before Lean imports them.
//! Both the cache and this local checksum record must be trusted.
use super::{Clock, Error, LakeLock, Runner, TACTICS, partition};
use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hasher},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
};

const RECORD: &str = "objects";
const STAGE: &str = "Vermilion cache";

fn object_name(source: &str) -> PathBuf {
    Path::new(source)
        .strip_prefix("Vermilion")
        .unwrap()
        .with_extension("olean")
}

// Enumerate the pinned set so a missing module fails the comparison even
// when Lake's own trace and .hash files still exist.
fn inventory(runner: &Runner<'_, impl Clock>, dir: &Path) -> Result<Vec<u8>, Error> {
    let mut record = Vec::new();
    let mut buffer = [0; 32 * 1024];
    for (source, _) in TACTICS {
        runner.remaining(STAGE)?;
        let name = object_name(source);
        let path = dir.join("lib").join(&name);
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(Error::Evidence(format!(
                "invalid tactic object {}",
                path.display()
            )));
        }
        let mut file = File::open(&path)?;
        let mut hash = DefaultHasher::new();
        let mut left = meta.len();
        while left > 0 {
            runner.remaining(STAGE)?;
            let n = left.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            hash.write(&buffer[..n]);
            left -= n as u64;
        }
        writeln!(
            record,
            "{:016x} {} {}",
            hash.finish(),
            meta.len(),
            name.display()
        )?;
    }
    Ok(record)
}

fn intact(runner: &Runner<'_, impl Clock>, dir: &Path) -> Result<bool, Error> {
    for path in [
        dir.to_owned(),
        dir.join("lib"),
        dir.join("lib/Vstd"),
        dir.join("ir"),
    ] {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Ok(false);
        }
    }
    let path = dir.join(RECORD);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() {
        return Ok(false);
    }
    let actual = inventory(runner, dir)?;
    Ok(meta.len() == actual.len() as u64 && fs::read(path)? == actual)
}

// Only the run which created this generation can publish its first record.
// Interrupted builds and older caches must never supply unrecorded objects.
pub(super) struct Pending<'a> {
    dir: PathBuf,
    _lock: &'a LakeLock,
}

impl Pending<'_> {
    pub(super) fn record(self, runner: &Runner<'_, impl Clock>) -> Result<(), Error> {
        let bytes = inventory(runner, &self.dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&bytes)?;
        runner.remaining(STAGE)?;
        temp.persist_noclobber(self.dir.join(RECORD))
            .map_err(|e| e.error)?;
        Ok(())
    }
}

impl LakeLock {
    pub(super) fn link_tactics(
        &self,
        runner: &Runner<'_, impl Clock>,
        lean: &Path,
    ) -> Result<Option<Pending<'_>>, Error> {
        runner.remaining(STAGE)?;
        let dir = self.cache.join(format!("vrml-v2-{}", partition(TACTICS)));
        let fresh = match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match intact(runner, &dir) {
                Ok(true) => false,
                Ok(false) | Err(Error::Io(_) | Error::Evidence(_)) => {
                    if runner.verbose {
                        eprintln!(
                            "[cache] missing or changed Vermilion objects or record. Rebuilding tactics in this workspace only."
                        );
                    }
                    // Keep the packages link, never link either tactic
                    // directory or modify the suspect generation.
                    return Ok(None);
                }
                Err(e) => return Err(e),
            },
            Err(e) => return Err(e.into()),
        };
        let build = lean.join(".lake/build");
        let mut dirs = fs::DirBuilder::new();
        dirs.recursive(true).mode(0o700);
        for (shared, local) in [("lib", "lib/lean"), ("ir", "ir")] {
            let local = build.join(local);
            let shared = dir.join(shared);
            if fresh {
                dirs.create(&shared)?;
            }
            dirs.create(&local)?;
            symlink(shared.canonicalize()?, local.join("Vermilion"))?;
        }
        Ok(fresh.then_some(Pending { dir, _lock: self }))
    }
}

#[cfg(test)]
pub(super) fn write_test_objects(lib: &Path) {
    for (source, _) in TACTICS {
        let path = lib.join(object_name(source));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"object").unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::link_packages;
    use std::time::Duration;

    #[test]
    fn incomplete_or_damaged_objects_leave_the_cache_unchanged_and_force_local_tactics() {
        for damage in [
            "interrupted",
            "empty",
            "short",
            "same length",
            "missing nested",
            "record",
        ] {
            let cache = tempfile::tempdir().unwrap();
            let first = tempfile::tempdir().unwrap();
            let second = tempfile::tempdir().unwrap();
            let runner = Runner::for_test(first.path());
            let previous = cache.path().join(format!("vrml-{}", partition(TACTICS)));
            fs::create_dir(&previous).unwrap();
            fs::write(previous.join("marker"), b"old").unwrap();
            let guard = link_packages(&runner, first.path(), cache.path()).unwrap();
            let new = guard.link_tactics(&runner, first.path()).unwrap().unwrap();
            let dir = new.dir.clone();
            let record = dir.join(RECORD);
            let object = dir.join("lib/Obligations.olean");
            let nested = dir.join("lib/Vstd/Map.olean");
            write_test_objects(&dir.join("lib"));
            assert!(!record.exists());
            if damage == "interrupted" {
                drop(new);
            } else {
                new.record(&runner).unwrap();
                match damage {
                    "empty" => fs::write(&object, b"").unwrap(),
                    "short" => fs::write(&object, b"obj").unwrap(),
                    "same length" => fs::write(&object, b"oBject").unwrap(),
                    "missing nested" => fs::remove_file(&nested).unwrap(),
                    "record" => fs::write(&record, b"invalid").unwrap(),
                    _ => unreachable!(),
                }
            }
            drop(guard);
            let snapshot = || [&record, &object, &nested].map(|path| fs::read(path).ok());
            let before = snapshot();

            let guard = link_packages(&runner, second.path(), cache.path()).unwrap();
            assert!(
                guard
                    .link_tactics(&runner, second.path())
                    .unwrap()
                    .is_none()
            );
            let lake = second.path().join(".lake");
            assert!(lake.join("packages").is_symlink());
            for path in ["build/lib/lean/Vermilion", "build/ir/Vermilion"] {
                assert!(!lake.join(path).is_symlink(), "{damage}");
            }
            let contender = File::open(cache.path().join("lock")).unwrap();
            assert!(matches!(
                contender.try_lock(),
                Err(fs::TryLockError::WouldBlock)
            ));
            write_test_objects(&lake.join("build/lib/lean/Vermilion"));
            assert_eq!(snapshot(), before, "{damage}");
            assert_eq!(fs::read(previous.join("marker")).unwrap(), b"old");
        }
    }

    #[test]
    fn expired_budget_cannot_publish_a_cache_record() {
        let cache = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let runner = Runner::for_test(workspace.path());
        let guard = link_packages(&runner, workspace.path(), cache.path()).unwrap();
        let new = guard
            .link_tactics(&runner, workspace.path())
            .unwrap()
            .unwrap();
        write_test_objects(&new.dir.join("lib"));
        let record = new.dir.join(RECORD);
        let expired = Runner::simulated(Duration::ZERO);
        assert!(matches!(new.record(&expired), Err(Error::Timeout(STAGE))));
        assert!(!record.exists());
    }
}
