//! One private capture per Cargo command, shared by its test binaries and
//! descendants. Only trusted local projects running serial tests are supported.
//! Overlap, interruption or exceeding the journal limit invalidates the capture.
//! A complete trace describes attempts, including real operation errors. The
//! caller still has to check that a requested fault actually took effect.

mod wire;

#[cfg(test)]
mod tests;

use std::{
    fs,
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::Command,
};
use tempfile::TempDir;
use verificable::testing::fault::Action;
pub(super) use wire::MAX_CALLS;
use wire::{DIRECTORY, POLICY, POLICY_BYTES, PREFIX, SLOT, open, reservations};

/// Rust items for a local module in the instrumented function.
pub(super) const RUNTIME: &str = concat!(
    include_str!("events/wire.rs"),
    "\n",
    include_str!("events/runtime.rs")
);

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct Call {
    pub nth: usize,
    pub len: Option<usize>,
    pub outcome: String,
    /// A short ASCII name or path from a thread under `--test-threads=1`.
    /// This label alone cannot establish the identity of a test.
    pub test: Option<String>,
    /// Private evidence only. Fold this into the caller digest before reuse.
    #[serde(skip)]
    pub binary: Option<String>,
}

pub(super) struct Capture {
    dir: TempDir,
    policy: String,
    nth: usize,
    action: wire::Action,
}

impl Capture {
    #[cfg(test)]
    pub fn new(id: &str, injection: Option<(usize, Action)>) -> Result<Self, String> {
        Self::new_in(&std::env::temp_dir(), id, injection)
    }

    pub fn new_in(
        scratch: &Path,
        id: &str,
        injection: Option<(usize, Action)>,
    ) -> Result<Self, String> {
        if id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("expected a 64-digit lowercase fault point ID".into());
        }
        let (nth, action, kind) = match injection {
            None => (0, wire::Action::Pass, "pass".into()),
            Some((nth, _)) if !(1..=MAX_CALLS).contains(&nth) => {
                return Err(format!("fault call number must be in 1..={MAX_CALLS}"));
            }
            Some((_, Action::PartialWrite(0))) => {
                return Err("partial write needs a nonempty prefix".into());
            }
            Some((n, Action::Fail)) => (n, wire::Action::Fail, "fail".into()),
            Some((n, Action::LoseResponse)) => (n, wire::Action::LoseResponse, "lose".into()),
            Some((n, Action::PartialWrite(size))) => {
                (n, wire::Action::PartialWrite(size), size.to_string())
            }
        };
        let (dir, policy) = prepare(scratch, id, nth, &kind)
            .map_err(|e| format!("cannot create fault capture: {e}"))?;
        Ok(Self {
            dir,
            policy,
            nth,
            action,
        })
    }

    /// Let Cargo supply the build-script marker even if the caller inherited it.
    pub fn configure(&self, command: &mut Command) {
        command
            .env_remove(wire::BUILD_CFG)
            .env(DIRECTORY, self.dir.path())
            .env(POLICY, &self.policy);
    }

    /// Read after the command and its descendants have exited. No matching
    /// calls yields an empty list. An unfinished call is always an error.
    pub fn read(&self) -> Result<Vec<Call>, String> {
        self.journal()
            .map_err(|e| format!("incomplete or invalid fault capture: {e}"))
    }

    fn journal(&self) -> io::Result<Vec<Call>> {
        let path = self.dir.path();
        wire::capture_name(path).ok_or(io::ErrorKind::InvalidData)?;
        let starts =
            wire::JournalLock::acquire(open(&path.join("starts"))?).map_err(io::Error::from)?;
        let mut state = String::new();
        open(&path.join("policy"))?
            .take((POLICY_BYTES + MAX_CALLS + 1) as u64)
            .read_to_string(&mut state)?;
        let count = reservations(&state, &self.policy).ok_or_else(|| {
            let reason = match state.as_str() {
                wire::BUSY => wire::BUSY.to_owned(),
                wire::LIMIT => format!("{} (limit {MAX_CALLS})", wire::LIMIT),
                wire::INCOMPATIBLE => wire::INCOMPATIBLE.to_owned(),
                _ => "invalid fault configuration or interrupted recording".to_owned(),
            };
            io::Error::new(io::ErrorKind::InvalidData, reason)
        })?;
        let inconsistent = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "missing or inconsistent fault records",
            )
        };
        let finishes = open(&path.join("finishes"))?;
        let bytes = (count * SLOT) as u64;
        if starts.file().metadata()?.len() != bytes || finishes.metadata()?.len() != bytes {
            return Err(inconsistent());
        }
        // Compare the journals as a stream. Allocate only for the bounded
        // number of reservations, never for a length supplied by a file.
        let mut first = BufReader::new(starts.file());
        let mut second = BufReader::new(finishes);
        let mut a = [0; SLOT];
        let mut b = [0; SLOT];
        let mut calls = Vec::with_capacity(count);
        for nth in 1..=count {
            first.read_exact(&mut a)?;
            second.read_exact(&mut b)?;
            if a != b {
                return Err(inconsistent());
            }
            calls.push(self.decode(nth, &a).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid fault record for call {nth}"),
                )
            })?);
        }
        if !first.fill_buf()?.is_empty() || !second.fill_buf()?.is_empty() {
            return Err(inconsistent());
        }
        starts.release()?;
        Ok(calls)
    }

    fn decode(&self, nth: usize, slot: &[u8]) -> Option<Call> {
        let record = std::str::from_utf8(slot).ok()?.trim_end_matches(' ');
        let mut fields = record.split(' ');
        if fields.next()? != nth.to_string() {
            return None;
        }
        let len = match fields.next()? {
            "-" => None,
            value => {
                let n = value.parse::<usize>().ok()?;
                if n.to_string() != value {
                    return None;
                }
                Some(n)
            }
        };
        let test = match fields.next()? {
            "-" => None,
            name if wire::test_label(name) => Some(name.to_owned()),
            _ => return None,
        };
        let binary = match fields.next()? {
            "-" => None,
            name if test.is_some() && wire::binary_name(name) => Some(name.to_owned()),
            _ => return None,
        };
        let outcome = fields.next()?;
        let expected = if nth == self.nth {
            self.action
        } else {
            wire::Action::Pass
        };
        if fields.next().is_some() || !expected.accepts(len, outcome) {
            return None;
        }
        Some(Call {
            nth,
            len,
            outcome: outcome.to_owned(),
            test,
            binary,
        })
    }
}

fn prepare(scratch: &Path, id: &str, nth: usize, kind: &str) -> io::Result<(TempDir, String)> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(PREFIX);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir_in(std::path::absolute(scratch)?)?;
    let name = wire::capture_name(dir.path()).ok_or(io::ErrorKind::InvalidData)?;
    let policy = format!("{name} {id} {nth} {kind}");
    if policy.len() >= POLICY_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::write(dir.path().join("policy"), format!("{policy}\n"))?;
    fs::File::create_new(dir.path().join("starts"))?;
    fs::File::create_new(dir.path().join("finishes"))?;
    Ok((dir, policy))
}
