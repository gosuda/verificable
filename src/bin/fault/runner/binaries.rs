//! Cargo emits test artifacts in build order. Only its subsequent Running
//! lines establish the order of the serial libtest inventories. Require a
//! one-to-one match before using a basename to distinguish identical labels.
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

#[derive(Deserialize)]
struct Message {
    reason: String,
    profile: Option<Profile>,
    executable: Option<String>,
}

#[derive(Deserialize)]
struct Profile {
    test: bool,
}

pub(super) fn order(stdout: &[u8], stderr: &[u8]) -> Option<Vec<String>> {
    let mut paths = BTreeMap::new();
    let mut messages = stdout
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty());
    loop {
        let message: Message = serde_json::from_slice(messages.next()?).ok()?;
        if message.reason == "build-finished" {
            break;
        }
        if message.reason == "compiler-artifact"
            && message.profile?.test
            && let Some(path) = message.executable
        {
            let name = Path::new(&path).file_name()?.to_str()?.to_owned();
            if paths.insert(name, path).is_some() {
                return None;
            }
        }
    }
    let mut binaries = Vec::new();
    for line in std::str::from_utf8(stderr).ok()?.lines() {
        let Some(running) = line.trim_start().strip_prefix("Running ") else {
            continue;
        };
        // Both the source and the executable path can contain parentheses.
        // Use the basename to look up the exact path Cargo must have run.
        let running = running.strip_suffix(')')?;
        let name = Path::new(running).file_name()?.to_str()?;
        let (name, path) = paths.remove_entry(name)?;
        running.strip_suffix(path.as_str())?.strip_suffix(" (")?;
        binaries.push(name);
    }
    (!binaries.is_empty() && paths.is_empty()).then_some(binaries)
}
