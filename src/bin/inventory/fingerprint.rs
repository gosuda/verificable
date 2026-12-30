//! Identifiers for the observed inputs of a complete inventory. They never
//! supply proof evidence and are deliberately absent from required reviews.
use super::build::Settings;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write};

pub(super) fn hex(digest: &[u8]) -> String {
    let mut hash = String::with_capacity(64);
    for byte in digest {
        write!(hash, "{byte:02x}").expect("write to string");
    }
    hash
}

// Compact UTF-8 JSON provides framing for paths, strings and arrays. Sort
// object keys even if another crate enables serde_json's preserve_order.
fn identify(domain: &str, value: &impl Serialize) -> String {
    let mut data = serde_json::json!([domain, value]);
    data.sort_all_objects();
    hex(&Sha256::digest(data.to_string()))
}

#[derive(Serialize)]
pub(super) struct Fingerprints<'a> {
    pub source_sha256: String,
    pub build_sha256: String,
    sources: &'a BTreeMap<String, String>,
}

impl<'a> Fingerprints<'a> {
    pub fn new(sources: &'a BTreeMap<String, String>, settings: &Settings) -> Self {
        Self {
            source_sha256: identify("verificable.inventory.source.v1", sources),
            build_sha256: identify("verificable.inventory.build.v1", settings),
            sources,
        }
    }
}
