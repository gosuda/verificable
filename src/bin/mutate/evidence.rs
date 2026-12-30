//! A result describes one selected function in one run. The caller must
//! require a passing run on the pristine source before comparing a mutant.
mod lean;
mod pbt;
#[cfg(test)]
mod tests;

use serde::{Serialize, de::DeserializeOwned};
use std::{path::Path, process::Command, time::Duration};
use verificable::testing::Edition;

#[derive(Debug, Clone, Copy)]
pub enum Observer {
    Pbt,
    Lean,
}

/// Only allowlisted labels and counts cross the reporting boundary. In
/// particular, a replay token can disclose the input even without its text.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Evidence {
    pub status: &'static str,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub property: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reproduced: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replayed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_required: Option<bool>,
}

impl Evidence {
    pub fn new(status: &'static str, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
            edition: None,
            property: None,
            inputs: None,
            seed: None,
            failure_kind: None,
            reproduced: None,
            replayed: None,
            review_required: None,
        }
    }
}

// A file-wide success can be entirely due to an unrelated function. Never
// drop the owner from a method or fall back to the whole file.
fn selection<'a>(
    observer: Observer,
    function: Option<&'a str>,
    edition: &str,
) -> Result<(&'a str, Edition), &'static str> {
    let name = function.ok_or("No function was identified for this mutation.")?;
    let valid = |part: &str| {
        part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && syn::parse_str::<syn::Ident>(part).is_ok()
    };
    if !name.split("::").all(valid) || name.matches("::").count() > 1 {
        return Err("The observer needs a Rust function name or Type::method.");
    }
    // The proof workspace uses the fixed edition in lean/input.toml.
    // Rechecking the same text under a different edition can change its meaning.
    let edition = Edition::named(edition).ok_or("Unsupported Rust edition for this observer.")?;
    if matches!(observer, Observer::Lean) && edition != Edition::Rust2024 {
        return Err("Lean rechecks only support Rust edition 2024.");
    }
    Ok((name, edition))
}

// Deserialize the CLI object directly so duplicate evidence fields are
// rejected. Validate UTF-8 even in private fields that serde skips.
fn parse<T: DeserializeOwned>(stdout: &[u8]) -> Option<T> {
    let text = std::str::from_utf8(stdout).ok()?;
    if !text.trim_start().starts_with('{') {
        return None;
    }
    serde_json::from_str(text).ok()
}

impl Observer {
    pub fn command(
        self,
        cli: &Path,
        original: &Path,
        file: &Path,
        function: Option<&str>,
        timeout: Duration,
        edition: &str,
    ) -> Result<Command, String> {
        let (name, edition) = selection(self, function, edition)?;
        if timeout.is_zero() {
            return Err("The observer has no time remaining.".into());
        }
        let mut command = Command::new(cli);
        match self {
            Self::Pbt => {
                let seconds = timeout
                    .as_secs()
                    .saturating_add(u64::from(timeout.subsec_nanos() != 0));
                command
                    .args([
                        "test",
                        "--json",
                        "--pbt",
                        "--edition",
                        edition.as_str(),
                        "--timeout",
                    ])
                    .arg(seconds.to_string());
            }
            Self::Lean => {
                // compare has no timeout flag. The runner bounds both commands.
                command.args(["compare", "--json", "--baseline"]);
                if original.as_os_str().as_encoded_bytes().starts_with(b"-") {
                    command.arg(Path::new(".").join(original));
                } else {
                    command.arg(original);
                }
                command.arg("--recheck");
            }
        }
        command.args(["--function", name, "--"]);
        // Even after the option separator, test treats a lone dash as stdin.
        if file == Path::new("-") {
            command.arg("./-");
        } else {
            command.arg(file);
        }
        Ok(command)
    }

    pub fn evaluate(
        self,
        code: Option<i32>,
        stdout: &[u8],
        function: Option<&str>,
        edition: &str,
    ) -> Evidence {
        let (name, edition) = match selection(self, function, edition) {
            Ok(selection) => selection,
            Err(reason) => return Evidence::new("unsupported", reason),
        };
        let Some(code) = code.and_then(|code| u8::try_from(code).ok()) else {
            return Evidence::new("error", "The observer returned no valid exit code.");
        };
        let result = match self {
            Self::Pbt => pbt::evaluate(code, stdout, name, edition),
            Self::Lean => lean::evaluate(code, stdout, name),
        };
        result.unwrap_or_else(|| {
            Evidence::new(
                "error",
                "The observer did not return a valid report for this function and exit code.",
            )
        })
    }
}
