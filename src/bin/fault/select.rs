//! Treat Git paths as filters only. Files come from the snapshot, never the patch.
use super::{
    Failure, members,
    options::Options,
    source::{self, Site},
    tool,
};
use crate::mutate::{cargo::BuildFailure, sandbox::Sandbox};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};

pub(crate) type Added = BTreeMap<usize, String>;
const MAX_SOURCE: u64 = 8 * 1024 * 1024;
const MAX_SITES: usize = 4096;

pub(super) fn read(path: &Path, limit: u64) -> Result<String, Failure> {
    let mut text = String::new();
    if !path.metadata().is_ok_and(|m| m.is_file()) {
        return Err(tool("expected a regular file"));
    }
    let file = fs::File::open(path).map_err(|e| tool(e.to_string()))?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(tool("expected a regular file"));
    }
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| tool(e.to_string()))?;
    if text.len() as u64 > limit {
        return Err(tool(
            "fault input too large. Select a smaller file or patch",
        ));
    }
    Ok(text)
}

pub(super) fn source_text(root: &Path, file: &str) -> Result<String, Failure> {
    read(&root.join(file), MAX_SOURCE)
}

fn range(field: &str) -> Option<(usize, usize)> {
    let (start, count) = field.split_once(',').unwrap_or((field, "1"));
    Some((start.parse().ok()?, count.parse().ok()?))
}

pub(crate) fn patch(text: &str) -> Option<BTreeMap<String, Added>> {
    let mut additions = BTreeMap::new();
    let mut file = None;
    let mut lines = text.lines();
    let mut saw_patch = false;
    while let Some(line) = lines.next() {
        if line.starts_with("diff --git ") {
            saw_patch = true;
            file = None;
        } else if line.starts_with("--- ") {
            saw_patch = true;
            let path = lines.next()?.strip_prefix("+++ ")?.trim_end_matches('\t');
            file = Some(if path == "/dev/null" {
                path
            } else {
                path.strip_prefix("b/")?
            });
        } else if let Some(header) = line.strip_prefix("@@ -") {
            let file = file?;
            let (fields, _) = header.split_once(" @@")?;
            let (old, new) = fields.split_once(" +")?;
            let (_, mut removed) = range(old)?;
            let (mut index, mut added) = range(new)?;
            while removed > 0 || added > 0 {
                let row = lines.next()?;
                if row == r"\ No newline at end of file" {
                    continue;
                }
                if row.starts_with(['-', ' ']) {
                    removed = removed.checked_sub(1)?;
                    if row.starts_with('-') {
                        continue;
                    }
                }
                added = added.checked_sub(1)?;
                if let Some(value) = row.strip_prefix('+') {
                    if index == 0 || file == "/dev/null" {
                        return None;
                    }
                    if additions
                        .entry(file.to_owned())
                        .or_insert_with(Added::new)
                        .insert(index, value.to_owned())
                        .is_some()
                    {
                        return None;
                    }
                } else if !row.starts_with(' ') {
                    return None;
                }
                index = index.checked_add(1)?;
            }
        } else if line.starts_with("@@") || line.starts_with(['+', '-']) {
            return None;
        }
    }
    (saw_patch || text.is_empty()).then_some(additions)
}

pub(crate) fn matches_source(changes: &Added, source: &str) -> bool {
    let mut changes = changes.iter().peekable();
    for (i, line) in source.lines().enumerate() {
        if let Some((&n, expected)) = changes.peek().copied()
            && n == i + 1
        {
            if expected != line {
                return false;
            }
            changes.next();
        }
    }
    changes.next().is_none()
}

pub(super) fn sites(
    sandbox: &Sandbox,
    options: &Options,
    diff: Option<&str>,
    deadline: Instant,
    build: &mut Option<BuildFailure>,
) -> Result<Vec<Site>, Failure> {
    let root = sandbox.pristine();
    let changes = diff
        .map(|text| {
            patch(text).ok_or_else(|| {
                (
                    2,
                    "expected a Git patch with unquoted paths and valid hunks".to_owned(),
                )
            })
        })
        .transpose()?;
    let mut files = Vec::new();
    let mut multiple = false;
    let mut pending = vec![(root.to_owned(), None::<PathBuf>)];
    while let Some((dir, mut owner)) = pending.pop() {
        let package = dir.join("Cargo.toml").is_file();
        if package {
            multiple |= dir != root;
            owner = None;
        }
        for entry in fs::read_dir(&dir).map_err(|e| tool(e.to_string()))? {
            let path = entry.map_err(|e| tool(e.to_string()))?.path();
            if path.is_dir() {
                let source = if package && path.file_name().is_some_and(|s| s == "src") {
                    Some(dir.strip_prefix(root).unwrap().to_owned())
                } else {
                    owner.clone()
                };
                pending.push((path, source));
            } else if let Some(owner) = &owner
                && path.extension().is_some_and(|s| s == "rs")
            {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .ok_or_else(|| tool("expected a UTF-8 path"))?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                if options.file.as_ref().is_none_or(|pattern| *pattern == name)
                    && changes
                        .as_ref()
                        .is_none_or(|patch| patch.contains_key(&name))
                {
                    files.push((name, owner.clone()));
                }
            }
        }
    }
    if multiple || options.package.is_some() || options.workspace {
        let members = members::select(sandbox, options, deadline, build)?;
        files.retain(|(_, dir)| members.contains(dir));
    }
    if files.is_empty() && options.file.is_some() {
        return Err((
            2,
            "expected an exact project-relative Rust source path".into(),
        ));
    }
    files.sort();
    let mut result = Vec::new();
    let mut ids = BTreeSet::new();
    for (file, _) in files {
        let text = source_text(root, &file)?;
        let added = changes.as_ref().and_then(|m| m.get(&file));
        if added.is_some_and(|lines| !matches_source(lines, &text)) {
            return Err((2, format!("patch and source differ for {file}")));
        }
        for site in source::discover(&file, &text).map_err(tool)? {
            if site.file != file || site.line == 0 || site.line > site.end_line {
                return Err(tool("inconsistent fault site"));
            }
            if options.id.as_ref().is_some_and(|id| id != &site.id)
                || added.is_some_and(|l| l.range(site.line..=site.end_line).next().is_none())
            {
                continue;
            }
            if !ids.insert(site.id.clone()) {
                return Err(tool("ambiguous fault site ID"));
            }
            if result.len() == MAX_SITES {
                return Err(tool("too many fault sites. Narrow --file or --in-diff"));
            }
            result.push(site);
        }
    }
    if options.id.is_some() && result.is_empty() {
        return Err((2, "site not found. Preview the current source again".into()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_lines_are_distinct_from_context_and_removed_lines() {
        let diff = "--- a/src/path with space.rs\t\n+++ b/src/path with space.rs\t\n@@ -1,3 +1,3 @@ fn f\n context\n-old\n+++ b/literal\n more\n@@ -5 +5,0 @@\n-removal\n";
        let changes = &patch(diff).unwrap()["src/path with space.rs"];
        assert_eq!(changes.len(), 1);
        assert!(matches_source(changes, "other\n++ b/literal\n"));
        assert!(!matches_source(changes, "other\n"));
        assert!(!matches_source(changes, "other\nchanged\n"));
        assert!(patch("").unwrap().is_empty());
        assert!(patch("garbage").is_none());
        assert!(patch("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -0,0 +1,2 @@\n+only one").is_none());
    }
}
