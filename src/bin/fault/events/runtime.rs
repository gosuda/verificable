use ::std::{
    env,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    thread,
};

pub struct Attempt {
    pub action: Action,
    recording: Option<Recording>,
}

struct Recording {
    dir: PathBuf,
    starts: JournalLock,
    finishes: File,
    prefix: String,
    len: Option<usize>,
}

// Reuse at most one unlocked pair. Each concurrent attempt must open an
// independent handle to contend for the process lock. Always reopen the
// separate policy file so its count cannot go stale along with both copies.
struct Journals {
    process: u32,
    dir: PathBuf,
    starts: File,
    finishes: File,
}

static IDLE: Mutex<Option<Journals>> = Mutex::new(None);

fn journals(dir: &Path) -> Option<Journals> {
    let process = ::std::process::id();
    let idle = IDLE.try_lock().ok().and_then(|mut pair| pair.take());
    if let Some(pair) = idle.filter(|p| p.process == process && p.dir == dir) {
        return Some(pair);
    }
    Some(Journals {
        process,
        dir: dir.to_owned(),
        starts: open(&dir.join("starts")).ok()?,
        finishes: open(&dir.join("finishes")).ok()?,
    })
}

fn inactive() -> Attempt {
    Attempt {
        action: Action::Pass,
        recording: None,
    }
}

pub fn begin(point: &str, len: Option<usize>) -> Attempt {
    configured(point, len).unwrap_or_else(inactive)
}

fn configured(point: &str, len: Option<usize>) -> Option<Attempt> {
    // Cargo sets CARGO_CFG_* for build scripts, including ones which
    // compile the same file as the test. Their children inherit it too.
    // OUT_DIR can also be set on tests and a test child need not run libtest.
    if env::var_os(BUILD_CFG).is_some() {
        return None;
    }
    let dir = PathBuf::from(env::var_os(DIRECTORY)?);
    let name = capture_name(&dir)?;
    let mut policy = open(&dir.join("policy")).ok()?;
    // Only the host needs to verify every reservation byte. Re-reading the
    // entire growing history on every call would make observation quadratic.
    let mut state = String::new();
    (&policy)
        .take(POLICY_BYTES as u64)
        .read_to_string(&mut state)
        .ok()?;
    // Do not change any files at an unrelated path inherited from the shell.
    if state.split_once(' ')?.0 != name {
        return None;
    }
    let attempt = reserve(&dir, &mut policy, &state, point, len);
    if attempt.is_none() {
        // Invalidate the capture even if there is no space for another record.
        let _ = policy.set_len(0);
    }
    attempt
}

fn reject(policy: &mut File, reason: &str) -> Option<Attempt> {
    policy.set_len(0).ok()?;
    policy.rewind().ok()?;
    policy.write_all(reason.as_bytes()).ok()?;
    Some(inactive())
}

fn reserve(
    dir: &Path,
    policy: &mut File,
    state: &str,
    point: &str,
    len: Option<usize>,
) -> Option<Attempt> {
    let expected = env::var(POLICY).ok()?;
    reservations(state, &expected)?;
    let (_, target) = expected.split_once(' ')?;
    let (id, rule) = target.split_once(' ')?;
    if id != point {
        return Some(inactive());
    }

    // Keep the nonblocking process lock until finish, including while the
    // operation runs. Overlap has no reproducible serial call number.
    let pair = journals(dir)?;
    let starts = match JournalLock::acquire(pair.starts) {
        Ok(lock) => lock,
        Err(fs::TryLockError::WouldBlock) => return reject(policy, BUSY),
        Err(fs::TryLockError::Error(_)) => return None,
    };
    // The independent count also detects losing both copies of the last
    // record. Read the length under the lock and leave the handle at EOF.
    let count = policy
        .seek(SeekFrom::End(0))
        .ok()?
        .checked_sub(expected.len() as u64 + 1)?;
    if count >= MAX_CALLS as u64 {
        return reject(policy, LIMIT);
    }
    let count = count as usize;
    let mut finishes = pair.finishes;
    let bytes = (count * SLOT) as u64;
    if starts.file().seek(SeekFrom::End(0)).ok()? != bytes
        || finishes.seek(SeekFrom::End(0)).ok()? != bytes
    {
        return None;
    }
    let nth = count + 1;
    let (selected, kind) = rule.split_once(' ')?;
    let action = if nth != selected.parse::<usize>().ok()? {
        Action::Pass
    } else {
        match kind {
            "fail" => Action::Fail,
            "lose" => Action::LoseResponse,
            _ => {
                let n = kind.parse::<usize>().ok()?;
                if n == 0 || len.is_none_or(|size| n >= size) {
                    return reject(policy, INCOMPATIBLE);
                }
                Action::PartialWrite(n)
            }
        }
    };

    policy.write_all(b".").ok()?;
    let prefix = prefix(nth, len);
    starts.file().write_all(prefix.as_bytes()).ok()?;
    Some(Attempt {
        action,
        recording: Some(Recording {
            dir: pair.dir,
            starts,
            finishes,
            prefix,
            len,
        }),
    })
}

fn prefix(nth: usize, len: Option<usize>) -> String {
    static SERIAL: OnceLock<bool> = OnceLock::new();
    static BINARY: OnceLock<Option<String>> = OnceLock::new();
    let current = thread::current();
    let test = current.name().filter(|name| test_label(name)).filter(|_| {
        *SERIAL.get_or_init(|| {
            env::args_os()
                .skip(1)
                .take(128)
                .any(|arg| arg == "--test-threads=1")
        })
    });
    let binary = test
        .and_then(|_| {
            BINARY
                .get_or_init(|| {
                    let exe = env::current_exe().ok()?;
                    let name = exe.file_name()?.to_str()?;
                    binary_name(name).then(|| name.to_owned())
                })
                .as_deref()
        })
        .unwrap_or("-");
    let test = test.unwrap_or("-");
    let size = len.map_or_else(|| "-".to_owned(), |n| n.to_string());
    ::std::format!("{nth} {size} {test} {binary} ")
}

impl Attempt {
    pub fn finish(self, outcome: &str) {
        let Some(mut active) = self.recording else {
            return;
        };
        if !self.action.accepts(active.len, outcome) {
            return;
        }
        let mut record = active.prefix;
        let start = record.len();
        record.push_str(outcome);
        let padded = ::std::format!("{record:<SLOT$}");
        let bytes = padded.as_bytes();
        // Never repair a partial write. A missing suffix or a different
        // second copy makes the host reject the entire run.
        if active.starts.file().write_all(&bytes[start..]).is_err()
            || active.finishes.write_all(bytes).is_err()
        {
            return;
        }
        let Ok(starts) = active.starts.release() else {
            return;
        };
        if let Ok(mut idle) = IDLE.try_lock() {
            *idle = Some(Journals {
                process: ::std::process::id(),
                dir: active.dir,
                starts,
                finishes: active.finishes,
            });
        }
    }
}
