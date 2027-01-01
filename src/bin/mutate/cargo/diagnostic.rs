//! Extract a hint from a failed Cargo command. Only the enum may cross the
//! JSON boundary. Neither the hint nor the excerpt is evidence that a test ran.
use serde::Serialize;
use std::io::{Error, ErrorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cause {
    DiskFull,
    OfflineDependency,
    Lockfile,
    Unknown,
}

impl Cause {
    fn classify(stderr: &str) -> Self {
        let lower = stderr.to_ascii_lowercase();
        // The failing write may itself be a lockfile or dependency download.
        // Interpret bare OS codes on the host that produced the diagnostic.
        if lower.contains("no space left on device")
            || lower.contains("not enough space on the disk")
            || lower.contains("disk is full")
            || lower.contains("disk full")
            || lower
                .split_ascii_whitespace()
                .any(|word| word.trim_matches(['(', ')', ':', ',', '.']) == "enospc")
            || lower.split("(os error ").skip(1).any(|tail| {
                tail.split_once(')')
                    .and_then(|(code, _)| code.parse().ok())
                    .is_some_and(|code| {
                        Error::from_raw_os_error(code).kind() == ErrorKind::StorageFull
                    })
            })
        {
            return Self::DiskFull;
        }
        // Cargo's --locked help also suggests --offline. The presence of
        // either flag by itself says nothing about the cause.
        if (lower.contains("lock file")
            || lower.contains("lockfile")
            || lower.contains("cargo.lock"))
            && (lower.contains("--locked was passed")
                || lower.contains("needs to be updated")
                || lower.contains("is out of date")
                || lower.contains("is outdated")
                || lower.contains("cannot update")
                || lower.contains("failed to parse lock")
                || lower.contains("lock file version"))
        {
            return Self::Lockfile;
        }
        if lower.contains("no matching package named")
            || lower.contains("--offline was specified")
            || lower.contains("offline mode")
                && (lower.contains("resolution failures")
                    || lower.contains("checkout")
                    || lower.contains("failed to download"))
        {
            return Self::OfflineDependency;
        }
        Self::Unknown
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct BuildFailure {
    pub(crate) cause: Cause,
    #[serde(skip)]
    excerpt: Vec<String>,
}

impl BuildFailure {
    pub(crate) fn from_stderr(stderr: &[u8]) -> Self {
        let text = String::from_utf8_lossy(stderr);
        let mut excerpt: Vec<_> = text
            .lines()
            .rev()
            .filter(|line| !line.trim().is_empty())
            .take(5)
            .map(safe_suffix)
            .collect();
        excerpt.reverse();
        Self {
            cause: Cause::classify(&text),
            excerpt,
        }
    }

    pub(crate) fn message(&self) -> &'static str {
        match self.cause {
            Cause::DiskFull => "Disk full. Free space for Cargo and retry.",
            Cause::OfflineDependency => {
                "Cargo could not resolve a dependency offline. Check offline dependencies, Cargo.lock and the selected targets."
            }
            Cause::Lockfile => {
                "Cargo needs a valid, up-to-date lockfile. Check offline dependencies, Cargo.lock and the selected targets."
            }
            Cause::Unknown => {
                "Cargo did not complete the build. Check offline dependencies, Cargo.lock and the selected targets"
            }
        }
    }

    pub(crate) fn print_stderr(&self) {
        for line in &self.excerpt {
            println!("  | {line}");
        }
    }
}

// Budget the escaped UTF-8 bytes, keeping the end of a long diagnostic
// (often the OS error). Escape terminal controls and bidi overrides.
fn safe_suffix(line: &str) -> String {
    const LIMIT: usize = 256;
    let mut bytes = 0;
    let mut start = line.len();
    for (i, c) in line.char_indices().rev() {
        bytes += c.escape_debug().map(char::len_utf8).sum::<usize>();
        if bytes > LIMIT - 3 {
            break;
        }
        start = i;
    }
    let mut escaped = String::new();
    if start != 0 {
        escaped.push_str("...");
    }
    escaped.extend(line[start..].chars().flat_map(char::escape_debug));
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognize_cargo_variants_without_guessing_from_flags() {
        for (message, expected) in [
            ("", Cause::Unknown),
            (
                "error: failed running cargo test --locked --offline",
                Cause::Unknown,
            ),
            ("error: unexpected signal (os error 280)", Cause::Unknown),
            ("error: failed to build /tmp/enospc-helper", Cause::Unknown),
            (
                "no matching package named `enospc` found",
                Cause::OfflineDependency,
            ),
            (
                "error: failed to parse lock file at: C:\\PRIVATE\\Cargo.lock",
                Cause::Lockfile,
            ),
            (
                "error: cannot update the lock file. Try --offline instead",
                Cause::Lockfile,
            ),
            (
                "failed to download a crate\n  attempting to make an HTTP request, but --offline was specified",
                Cause::OfflineDependency,
            ),
            (
                "can't checkout in the offline mode",
                Cause::OfflineDependency,
            ),
            (
                "As a reminder, you're using offline mode (--offline) which can sometimes cause surprising resolution failures",
                Cause::OfflineDependency,
            ),
            (
                "No matching package named `example` found\nCaused by: ENOSPC",
                Cause::DiskFull,
            ),
            (
                "cannot update the lock file\nThere is not enough space on the disk. (os error 112)",
                Cause::DiskFull,
            ),
        ] {
            assert_eq!(Cause::classify(message), expected, "{message}");
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(Cause::classify("(os error 28)"), Cause::DiskFull);
        #[cfg(windows)]
        assert_eq!(Cause::classify("(os error 112)"), Cause::DiskFull);
    }

    #[test]
    fn classify_the_whole_error_but_only_display_a_safe_tail() {
        let text = format!(
            "No space left on device\nPRIVATE discarded\nfirst\r\n\nsecond\nthird\nfourth\n{}\x1b[31m\r\u{9b}\u{202e}\u{2028}last\n \n",
            "가🌐\x07".repeat(4096)
        );
        let failure = BuildFailure::from_stderr(text.as_bytes());
        assert!(failure.message().starts_with("Disk full"));
        let lines = &failure.excerpt;
        assert_eq!(lines.len(), 5);
        assert_eq!(&lines[..4], ["first", "second", "third", "fourth"]);
        let last = &lines[4];
        assert!(last.starts_with("...") && last.ends_with("last"));
        assert!(last.len() <= 256);
        assert!(!last.contains(char::is_control));
        assert!(!last.contains(['\u{202e}', '\u{2028}']));
        assert_eq!(
            serde_json::to_value(failure).unwrap(),
            serde_json::json!({"cause": "disk_full"})
        );
    }
}
