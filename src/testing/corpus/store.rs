//! One private, immutable file per concrete input and path. The case ID
//! excludes the failure and seed so a later failure keeps the same baseline.
use super::{Edition, Error, Saved, Selection, digest, invalid};
use crate::testing::{dst::Replay, generic, harness::choices};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

const FORMAT: u8 = 1;
const MAX_CASE: u64 = 64 * 1024;
const MAX_CASES: usize = 1024;

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Test {
    File {
        file: String,
        function: String,
        edition: String,
        property: String,
        requires: bool,
        asynchronous: bool,
    },
    Scenario {
        package: String,
        name: String,
        edition: String,
        engine: String,
    },
}

impl Test {
    pub fn matches(&self, target: Selection<'_>) -> bool {
        match (self, target) {
            (
                Self::File {
                    file,
                    function,
                    edition,
                    ..
                },
                Selection::File {
                    file: path,
                    function: name,
                    edition: year,
                },
            ) => file == path && function == name && edition == year.as_str(),
            (
                Self::Scenario { package, name, .. },
                Selection::Scenario {
                    package: pkg,
                    name: test,
                },
            ) => package == pkg && name == test,
            _ => false,
        }
    }

    pub fn engine(&self) -> &str {
        match self {
            Self::File { .. } => "pbt",
            Self::Scenario { engine, .. } => engine,
        }
    }

    pub fn controlled(&self) -> bool {
        matches!(self.engine(), "model" | "sim" | "threads")
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Case {
    pub test: Test,
    pub replay: String,
    pub observations: String,
    pub failure: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    format: u8,
    case: Case,
    checksum: String,
}

fn malformed() -> Error {
    invalid("invalid or unsupported regression entry")
}

pub(super) fn arguments<'a>(function: &str, replay: &'a str) -> Result<&'a str, Error> {
    if function.contains("::<") {
        generic::choices(function, replay)
    } else {
        Ok(replay)
    }
}

impl Case {
    fn id(&self) -> Result<String, Error> {
        let hash = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        if !hash(&self.observations) || !hash(&self.failure) || self.replay.len() > 24_000 {
            return Err(malformed());
        }
        match &self.test {
            Test::File {
                function,
                edition,
                property,
                ..
            } => {
                let token = arguments(function, &self.replay)?;
                let words = choices::decode(token).ok_or_else(malformed)?;
                if Edition::named(edition).is_none()
                    || !matches!(property.as_str(), "contracts" | "panic_freedom")
                    || choices::encode(&words) != token
                {
                    return Err(malformed());
                }
                Ok(digest(&(&self.test, token)))
            }
            Test::Scenario {
                package,
                name,
                edition,
                engine,
            } => {
                let record = Replay::decode(&self.replay)?;
                if record.package != *package
                    || record.name != *name
                    || record.engine != *engine
                    || Edition::named(edition).is_none()
                    || !matches!(
                        engine.as_str(),
                        "tokio" | "turmoil" | "sim" | "model" | "threads"
                    )
                {
                    return Err(malformed());
                }
                Ok(digest(&(
                    &self.test,
                    record.corpus_input()?,
                    record.choices,
                )))
            }
        }
    }
}

fn check_directory(directory: &Path) -> Result<(), Error> {
    let metadata = match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(invalid("regression directory does not exist"));
        }
        result => result?,
    };
    if !metadata.is_dir() {
        return Err(invalid(
            "use a dedicated regression directory, without symlinks",
        ));
    }
    Ok(())
}

pub(super) fn load(directory: &Path) -> Result<Vec<(String, Case)>, Error> {
    check_directory(directory)?;
    let mut cases: Vec<(String, Case)> = Vec::new();
    for item in fs::read_dir(directory)? {
        let item = item?;
        if cases.len() == MAX_CASES
            || !item.file_type()?.is_file()
            || item.metadata()?.len() > MAX_CASE
        {
            return Err(malformed());
        }
        let mut bytes = Vec::new();
        File::open(item.path())?
            .take(MAX_CASE + 1)
            .read_to_end(&mut bytes)?;
        let entry: Entry = serde_json::from_slice(&bytes).map_err(|_| malformed())?;
        if bytes.len() as u64 > MAX_CASE
            || entry.format != FORMAT
            || digest(&entry.case) != entry.checksum
        {
            return Err(malformed());
        }
        let id = entry.case.id()?;
        if item.file_name().to_str() != Some(&format!("{id}.json")) {
            return Err(malformed());
        }
        if cases
            .first()
            .is_some_and(|(_, c)| c.test != entry.case.test)
        {
            return Err(invalid("use one corpus directory per test and edition"));
        }
        cases.push((id, entry.case));
    }
    cases.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(cases)
}

pub(super) fn save(directory: &Path, case: Case) -> Result<Saved, Error> {
    let id = case.id()?;
    let checksum = digest(&case);
    let entry = Entry {
        format: FORMAT,
        case,
        checksum,
    };
    let mut bytes = serde_json::to_vec_pretty(&entry).map_err(|_| malformed())?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_CASE {
        return Err(invalid("regression entry exceeds 64 KiB"));
    }
    if let Err(error) = fs::symlink_metadata(directory) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error.into());
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(directory)?;
    }
    let existing = load(directory)?;
    if existing
        .first()
        .is_some_and(|(_, c)| c.test != entry.case.test)
    {
        return Err(invalid("use one corpus directory per test and edition"));
    }
    if let Some((_, saved)) = existing.iter().find(|(key, _)| key == &id) {
        // Format 1 identifies model choices by rank. The same ranks can
        // select different runnable IDs or lead to different observations.
        if saved.test.controlled() && saved.observations != entry.case.observations {
            return Err(invalid(
                "regression conflict: same input and choices but different decisions or observations",
            ));
        }
        return Ok(Saved { id, created: false });
    }
    if existing.len() == MAX_CASES {
        return Err(invalid("regression directory already contains 1024 cases"));
    }
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(directory.join(format!("{id}.json")))
        .map_err(|e| e.error)?;
    Ok(Saved { id, created: true })
}
