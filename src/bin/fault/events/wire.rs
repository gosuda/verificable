// Shared by the host and the local module in the instrumented function.
use ::std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

pub(super) const DIRECTORY: &str = "VERIFICABLE_FAULT_CAPTURE";
pub(super) const POLICY: &str = "VERIFICABLE_FAULT_POLICY";
pub(super) const BUILD_CFG: &str = "CARGO_CFG_TARGET_ARCH";
pub(super) const PREFIX: &str = "verificable-fault-";
pub(super) const MAX_CALLS: usize = 1024;
pub(super) const BUSY: &str = "overlapping fault calls";
pub(super) const LIMIT: &str = "too many fault calls";
pub(super) const INCOMPATIBLE: &str = "partial write requires a strict, nonempty prefix";
const MAX_LABEL: usize = 128;
// Four digits, a usize length, a 128-byte test path, an outcome and spaces.
pub(super) const SLOT: usize = 192;

pub(super) fn capture_name(dir: &Path) -> Option<&str> {
    let name = dir.file_name()?.to_str()?;
    (dir.is_absolute() && name.starts_with(PREFIX) && fs::symlink_metadata(dir).ok()?.is_dir())
        .then_some(name)
}

pub(super) fn open(path: &Path) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    File::options().read(true).write(true).open(path)
}

pub(super) struct JournalLock(File);

impl JournalLock {
    pub(super) fn acquire(file: File) -> Result<Self, fs::TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }

    pub(super) fn file(&self) -> &File {
        &self.0
    }
}

impl Drop for JournalLock {
    fn drop(&mut self) {
        // A concurrent spawn can keep a duplicate descriptor alive past close.
        let _ = self.0.unlock();
    }
}

pub(super) fn bounded(file: &File, limit: usize) -> io::Result<String> {
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

pub(super) fn reservations(state: &str, policy: &str) -> Option<usize> {
    let marks = state.strip_prefix(policy)?.strip_prefix('\n')?;
    (marks.len() <= MAX_CALLS && marks.bytes().all(|b| b == b'.')).then_some(marks.len())
}

fn identifier(part: &str) -> bool {
    let mut bytes = part.bytes();
    part != "_"
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn test_path(name: &str) -> bool {
    name.len() <= MAX_LABEL && name.contains("::") && name.split("::").all(identifier)
}

// A bare identifier may also name a top-level test. The runner checks
// candidates against the actual libtest inventory before accepting a run.
pub(super) fn test_label(name: &str) -> bool {
    test_path(name) || (name.len() <= MAX_LABEL && identifier(name))
}

#[derive(Clone, Copy)]
pub enum Action {
    Pass,
    Fail,
    LoseResponse,
    PartialWrite(usize),
}

impl Action {
    pub(super) fn accepts(self, len: Option<usize>, outcome: &str) -> bool {
        match self {
            Self::Pass => ::std::matches!(outcome, "returned" | "operation_error"),
            Self::Fail => outcome == "injected",
            Self::LoseResponse => ::std::matches!(outcome, "response_lost" | "operation_error"),
            Self::PartialWrite(n) => {
                n > 0
                    && len.is_some_and(|size| n < size)
                    && ::std::matches!(
                        outcome,
                        "partial_write" | "operation_error" | "short_mismatch"
                    )
            }
        }
    }
}
