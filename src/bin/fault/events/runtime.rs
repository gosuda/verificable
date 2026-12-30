use ::std::{
    env,
    io::{Seek, SeekFrom, Write},
    path::PathBuf,
    thread,
};

pub struct Attempt {
    pub action: Action,
    recording: Option<Recording>,
}

struct Recording {
    starts: JournalLock,
    finishes: File,
    prefix: String,
    len: Option<usize>,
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
    let state = bounded(&policy, SLOT + MAX_CALLS).ok()?;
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
    let count = reservations(state, &expected)?;
    let (_, target) = expected.split_once(' ')?;
    let (id, rule) = target.split_once(' ')?;
    if id != point {
        return Some(inactive());
    }

    // Keep the nonblocking process lock until finish, including while the
    // operation runs. Overlap has no reproducible serial call number.
    let starts = match JournalLock::acquire(open(&dir.join("starts")).ok()?) {
        Ok(lock) => lock,
        Err(fs::TryLockError::WouldBlock) => return reject(policy, BUSY),
        Err(fs::TryLockError::Error(_)) => return None,
    };
    if count == MAX_CALLS {
        return reject(policy, LIMIT);
    }
    let mut finishes = open(&dir.join("finishes")).ok()?;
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

    // The independent count also detects losing both copies of the last
    // record. The bounded read left this handle at the end of the policy.
    policy.write_all(b".").ok()?;
    let prefix = prefix(nth, len);
    starts.file().write_all(prefix.as_bytes()).ok()?;
    Some(Attempt {
        action,
        recording: Some(Recording {
            starts,
            finishes,
            prefix,
            len,
        }),
    })
}

fn prefix(nth: usize, len: Option<usize>) -> String {
    let current = thread::current();
    let test = current
        .name()
        .filter(|name| test_label(name))
        .filter(|_| {
            env::args_os()
                .skip(1)
                .take(128)
                .any(|arg| arg == "--test-threads=1")
        })
        .unwrap_or("-");
    let size = len.map_or_else(|| "-".to_owned(), |n| n.to_string());
    ::std::format!("{nth} {size} {test} ")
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
        if active.starts.file().write_all(&bytes[start..]).is_ok() {
            let _ = active.finishes.write_all(bytes);
        }
    }
}
