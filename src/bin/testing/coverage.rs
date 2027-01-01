//! LCOV is an additional result, never a test or proof outcome. A partial
//! report exports only measured targets. The coverage summary records any
//! omissions separately from whether the trace was written.
use serde_json::{Value, json};
use std::{fmt, io::Write, path::Path};
use verificable::testing::CodeCoverage;

pub(super) struct Export(Result<(), &'static str>);

impl Export {
    pub fn empty() -> Self {
        Self(Err("no measured source lines"))
    }

    fn status(&self) -> &'static str {
        if self.0.is_ok() {
            "written"
        } else {
            "not_written"
        }
    }

    pub fn json(&self) -> Value {
        json!({"status": self.status(), "reason": self.0.err()})
    }
}

impl fmt::Display for Export {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "lcov status={}", self.status())?;
        if let Err(reason) = self.0 {
            write!(f, " reason={reason}")?;
        }
        Ok(())
    }
}

pub(super) fn export<'a>(
    path: &Path,
    files: impl IntoIterator<Item = (&'a Path, &'a CodeCoverage)>,
) -> Export {
    let mut text = String::new();
    for (source, coverage) in files {
        let Some(source) = source
            .to_str()
            .filter(|s| *s != "-" && !s.contains(['\r', '\n']))
        else {
            return Export(Err("LCOV needs a UTF-8 source file path on one line"));
        };
        if cfg!(windows) {
            coverage.write_lcov(&source.replace('\\', "/"), &mut text);
        } else {
            coverage.write_lcov(source, &mut text);
        }
    }
    if text.is_empty() {
        return Export::empty();
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Do not truncate a previous report or the user's source file, even if
    // the destination is a symlink. Publish only a complete trace.
    let write = || {
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(text.as_bytes())?;
        file.persist_noclobber(path)?;
        Ok::<_, std::io::Error>(())
    };
    Export(write().map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => "the LCOV destination already exists",
        _ => "could not write the LCOV file. Choose a new file in an existing directory",
    }))
}
