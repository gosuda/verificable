//! Interpret cargo-mutants' list against the working copy. Never apply a diff.
mod listing;
mod source;
mod syntax;
#[cfg(test)]
mod tests;

use listing::Listed;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fmt::Write, ops::Range, path::Path};

const MAX_LIST: usize = 64 * 1024 * 1024;
const MAX_MUTANTS: usize = 65_536;

#[derive(Debug, Default)]
pub(super) struct Discovery {
    pub mutants: Vec<Mutation>,
    pub skipped: Vec<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct Mutation {
    pub id: String,
    pub package: String,
    pub file: String,
    pub function: Option<String>,
    pub line: usize,
    pub column: usize,
    pub genre: String,
    pub replacement: String,
    pub original: String,
    pub name: String,
    #[serde(skip)]
    range: Range<usize>,
    #[serde(skip)]
    source_hash: [u8; 32],
}

impl Mutation {
    pub fn apply(&self, source: &str) -> Result<String, String> {
        if source.get(self.range.clone()) != Some(self.original.as_str())
            || <[u8; 32]>::from(Sha256::digest(source)) != self.source_hash
        {
            return Err(format!("{} changed after mutation discovery", self.file));
        }
        let mut text = source.to_owned();
        text.replace_range(self.range.clone(), &self.replacement);
        Ok(text)
    }
}

pub(super) fn discover(root: &Path, raw: &[u8]) -> Result<Discovery, String> {
    if raw.len() > MAX_LIST {
        return Err(format!(
            "cargo-mutants list exceeds {MAX_LIST} bytes. Narrow it with --file or --package"
        ));
    }
    let rows: Vec<Listed> = serde_json::from_slice(raw)
        .map_err(|e| format!("invalid cargo-mutants JSON at {}:{}", e.line(), e.column()))?;
    if rows.len() > MAX_MUTANTS {
        return Err(format!(
            "cargo-mutants list exceeds {MAX_MUTANTS} entries. Narrow it with --file or --package"
        ));
    }
    let mut files = source::Files::new(root)?;
    let mut ids = HashSet::new();
    let mut result = Discovery::default();
    for row in rows {
        row.validate()?;
        let candidate = files.get(&row).and_then(|file| file.mutation(&row));
        match candidate {
            Ok(mutation) => {
                if !ids.insert(mutation.id.clone()) {
                    return Err(format!("duplicate or ambiguous mutation in {}", row.file));
                }
                result.mutants.push(mutation);
            }
            Err(reason) => result.skipped.push(json!({
                "file": row.file, "line": row.span.start.line, "column": row.span.start.column,
                "reason": reason,
            })),
        }
    }
    Ok(result)
}

// Lengths distinguish field boundaries even when the source contains separators.
fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

impl source::File {
    fn mutation(&self, row: &Listed) -> Result<Mutation, &'static str> {
        let (range, function_hash) = self.syntax.resolve(row)?;
        let original = self
            .text
            .get(range.clone())
            .ok_or("invalid Rust source range")?;
        if original == row.replacement || original.is_empty() {
            return Err("empty or unchanged mutation");
        }
        row.check_edit(&self.text, range.clone(), original)?;

        // The function hash includes its attributes and implementation. Relative
        // coordinates survive test insertions before the function, even inline.
        let function = row.function.as_ref().ok_or("missing function")?;
        let line = row.span.start.line;
        let column = row.span.start.column;
        let start = function.span.start;
        let relative_line = line - start.line;
        let relative_column = if line == start.line {
            column - start.column
        } else {
            column
        };
        let digest = hash(&[
            row.package.as_bytes(),
            row.file.as_bytes(),
            &function_hash,
            &(relative_line as u64).to_be_bytes(),
            &(relative_column as u64).to_be_bytes(),
            row.genre.as_bytes(),
            original.replace("\r\n", "\n").as_bytes(),
            row.replacement.as_bytes(),
        ]);
        let mut id = String::with_capacity(64);
        for byte in digest {
            write!(id, "{byte:02x}").expect("writing to a string");
        }
        Ok(Mutation {
            id,
            package: row.package.clone(),
            file: row.file.clone(),
            function: Some(function.function_name.clone()),
            line,
            column,
            genre: row.genre.clone(),
            replacement: row.replacement.clone(),
            original: original.to_owned(),
            name: row.name.clone(),
            range,
            source_hash: self.digest,
        })
    }
}
