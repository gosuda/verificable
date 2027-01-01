//! One bounded record per target. A writer takes a short lock, rereads the
//! latest record and replaces it atomically. Readers never wait on a writer.
use super::{Database, Error, digest, directory::private, import, invalid, store::arguments};
use crate::{dependencies::sha256, testing::harness::choices};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const FORMAT: u8 = 1;
const CASES: usize = 16;
const BYTES: u64 = 400 * 1024;
const TOKEN: usize = 24_000;
const EXPANDED: usize = 64 * 1024;
const LOCK_WAIT: Duration = Duration::from_millis(500);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Case {
    pub tape: String,
    pub input: String,
    pub failure: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u8,
    target: String,
    cases: Vec<Case>,
    checksum: String,
}

fn invalid_record() -> Error {
    invalid("invalid private examples record. Review it or run with --no-examples")
}

fn hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// Bound run expansion before decoding. A few bytes of text can otherwise
// ask the general replay decoder to allocate millions of choices.
fn bounded(tape: &str) -> Option<()> {
    let mut left = EXPANDED;
    for unit in tape.strip_prefix("v1-")?.split('_') {
        let (digits, n) = match unit.split_once('x') {
            Some((digits, n)) if !digits.is_empty() => (digits, n.parse::<usize>().ok()?),
            Some(_) => return None,
            None => (unit, 1),
        };
        left = left.checked_sub((digits.len() / 2).checked_mul(n)?)?;
    }
    Some(())
}

pub(super) fn valid(tape: &str) -> bool {
    tape.len() <= TOKEN
        && bounded(tape).is_some()
        && choices::decode(tape).is_some_and(|words| choices::encode(&words) == tape)
}

impl Case {
    pub fn confirmed(name: &str, token: &str, failure: &Value) -> Result<Self, Error> {
        if name.trim().is_empty()
            || failure["method"] != "pbt"
            || failure["reproduced"] != true
            || failure["replay"] != token
            || token.len() > TOKEN
            || !import::complete(failure)
        {
            return Err(import::bad_report());
        }
        let tape = arguments(name, token)?;
        if !valid(tape) {
            return Err(import::bad_report());
        }
        let (input, failure) = import::file_digests(failure)?;
        Ok(Self {
            tape: tape.to_owned(),
            input,
            failure,
        })
    }

    fn same_input(&self, other: &Case) -> bool {
        self.tape == other.tape && self.input == other.input
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || !private(&meta) || meta.len() > BYTES {
        return Err(invalid_record());
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || !private(&opened) || opened.len() > BYTES {
        return Err(invalid_record());
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != opened.len() {
        return Err(invalid_record());
    }
    Ok(Some(bytes))
}

fn check_lock(meta: &fs::Metadata) -> Result<(), Error> {
    if !meta.is_file() || !private(meta) || meta.len() != 0 {
        return Err(invalid_record());
    }
    Ok(())
}

fn lock(path: &Path, budget: Duration) -> Result<File, Error> {
    let start = Instant::now();
    let mut options = File::options();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = match options.create_new(true).open(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            check_lock(&fs::symlink_metadata(path)?)?;
            options.create_new(false).open(path)?
        }
        result => result?,
    };
    check_lock(&file.metadata()?)?;
    loop {
        let left = LOCK_WAIT.min(budget).saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(Error::Timeout("examples lock"));
        }
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(left.min(Duration::from_millis(5)));
            }
        }
    }
}

impl Database {
    pub(super) fn key(&self, name: &str) -> String {
        digest(&(
            "verificable/examples/v1",
            &self.path_id,
            name,
            self.edition.as_str(),
        ))
    }

    pub(super) fn unchanged(&self, key: &str, id: &Option<String>) -> bool {
        let path = self.directory.path.join(format!("{key}.json"));
        read(&path).is_ok_and(|bytes| bytes.map(|b| sha256(&b)) == *id)
    }

    pub(super) fn load(&self, key: &str) -> Result<(Option<String>, Vec<Case>), Error> {
        let path = self.directory.path.join(format!("{key}.json"));
        let Some(bytes) = read(&path)? else {
            return Ok((None, Vec::new()));
        };
        let record: Record = serde_json::from_slice(&bytes).map_err(|_| invalid_record())?;
        if record.format != FORMAT
            || record.target != key
            || !(1..=CASES).contains(&record.cases.len())
            || record.checksum != digest(&(FORMAT, key, &record.cases))
            || serde_json::to_vec(&record).map_err(|_| invalid_record())? != bytes
        {
            return Err(invalid_record());
        }
        for (i, case) in record.cases.iter().enumerate() {
            if !hex(&case.input)
                || !hex(&case.failure)
                || !valid(&case.tape)
                || record.cases[..i].iter().any(|c| c.same_input(case))
            {
                return Err(invalid_record());
            }
        }
        Ok((Some(sha256(&bytes)), record.cases))
    }

    pub(super) fn insert(&self, name: &str, case: Case, budget: Duration) -> Result<bool, Error> {
        let start = Instant::now();
        self.directory.check(true)?;
        let dir = &self.directory.path;
        let _writer = lock(
            &dir.join(".examples.lock"),
            budget.saturating_sub(start.elapsed()),
        )?;
        let key = self.key(name);
        let (_, mut cases) = self.load(&key)?;
        if cases.iter().any(|v| v.same_input(&case)) {
            return Ok(false);
        }
        if cases.len() == CASES {
            cases.remove(0);
        }
        cases.push(case);
        let record = Record {
            format: FORMAT,
            target: key.clone(),
            checksum: digest(&(FORMAT, &key, &cases)),
            cases,
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| invalid_record())?;
        if bytes.len() as u64 > BYTES {
            return Err(invalid_record());
        }
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(&bytes)?;
        file.flush()?;
        if start.elapsed() >= budget {
            return Err(Error::Timeout("examples"));
        }
        file.persist(dir.join(format!("{key}.json")))
            .map_err(|e| e.error)?;
        Ok(true)
    }
}
