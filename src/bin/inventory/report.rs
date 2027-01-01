use super::{
    Failure,
    build::{Context, Identity},
    fingerprint::Fingerprints,
    input,
    source::{Inventory, Row, State},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    name: String,
    mode: String,
    header_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    pub build: Identity,
    targets: Vec<Pin>,
}

#[derive(Serialize)]
struct Check<'a> {
    name: &'a str,
    status: &'static str,
}

impl Review {
    pub fn read(path: &Path) -> Result<Self, Failure> {
        let invalid =
            || input("Use the review object from inventory JSON, with nonempty, unique targets.");
        if !path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 2 * 1024 * 1024)
        {
            return Err(input(
                "Cannot read --required FILE as a regular file of at most 2 MiB.",
            ));
        }
        let review: Self = serde_json::from_slice(&fs::read(path).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        let mut names = HashSet::new();
        if review.targets.is_empty()
            || review.targets.iter().any(|t| {
                t.name.is_empty()
                    || t.name.contains(char::is_whitespace)
                    || !names.insert(&t.name)
                    || !matches!(t.mode.as_str(), "contracts" | "panic-freedom")
                    || t.header_sha256.len() != 64
                    || !t
                        .header_sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Err(invalid());
        }
        Ok(review)
    }

    fn proposed(build: &Identity, rows: &[Row]) -> Self {
        let targets = rows
            .iter()
            .filter(|r| r.selected)
            .filter_map(|r| {
                Some(Pin {
                    name: r.name.clone(),
                    mode: r.mode.clone()?,
                    header_sha256: r.header_sha256.clone()?,
                })
            })
            .collect();
        Self {
            build: build.clone(),
            targets,
        }
    }

    fn check(&self, rows: &[Row], complete: bool) -> Vec<Check<'_>> {
        let mut by_name = HashMap::<&str, Vec<&Row>>::new();
        for row in rows {
            by_name.entry(&row.name).or_default().push(row);
        }
        self.targets
            .iter()
            .map(|pin| {
                let same = by_name.get(pin.name.as_str());
                let mut active = same
                    .into_iter()
                    .flatten()
                    .filter(|row| row.compilation != State::Excluded);
                let status = match (active.next(), active.next()) {
                    (None, _) if same.is_none() && !complete => "unresolved",
                    (None, _) if same.is_none() => "missing",
                    (None, _) => "excluded",
                    (Some(_), Some(_)) => "ambiguous",
                    (Some(row), _) if row.compilation == State::Unresolved => "unresolved",
                    (Some(row), _) if !row.selected => "unsupported",
                    (Some(row), _)
                        if row.mode.as_ref() != Some(&pin.mode)
                            || row.header_sha256.as_ref() != Some(&pin.header_sha256) =>
                    {
                        "changed"
                    }
                    (Some(row), _) if row.proved => "proved",
                    _ => "unverified",
                };
                Check {
                    name: &pin.name,
                    status,
                }
            })
            .collect()
    }
}

pub(super) fn failure(review: Option<&Review>, (code, reason): &Failure) {
    let checks = review.map(|r| r.check(&[], false)).unwrap_or_default();
    let mut value = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "scope": "cargo-target", "verified": false, "project_verified": false,
        "inventory_complete": false, "exit_code": code, "error": reason,
        "status": if *code == 2 { "input_error" } else { "tool_error" },
        "build": null, "fingerprints": null, "items": [], "replayed": 0,
        "required": checks, "required_met": review.map(|_| false),
    });
    verificable::incremental::annotate(&mut value);
    println!("{value}");
}

pub(super) fn print(
    context: &Context,
    inventory: &Inventory,
    required: Option<&Review>,
    prove: bool,
    json: bool,
) -> Result<(), Failure> {
    let rows = &inventory.items;
    let complete = inventory.unresolved.is_empty();
    let settings = &context.settings;
    let fingerprints = complete.then(|| Fingerprints::new(&inventory.sources, settings));
    let checks = required
        .map(|r| r.check(rows, complete))
        .unwrap_or_default();
    let compiled = rows
        .iter()
        .filter(|r| r.compilation == State::Compiled)
        .count();
    let excluded = rows
        .iter()
        .filter(|r| r.compilation == State::Excluded)
        .count();
    let selected = rows.iter().filter(|r| r.selected).count();
    let proved = rows.iter().filter(|r| r.proved).count();
    let unsupported = rows.iter().filter(|r| r.status == "unsupported").count();
    let required_met = checks.iter().all(|c| c.status == "proved");
    let verified = complete && required_met && compiled > 0 && compiled == proved;
    let has = |status| rows.iter().any(|r| r.status == status);
    let (code, status) = if has("timeout") {
        (124, "timeout")
    } else if has("tool_error") {
        (3, "tool_error")
    } else if !complete {
        (8, "incomplete")
    } else if has("open_goals") {
        (1, "open_goals")
    } else if !required_met {
        (8, "required_unverified")
    } else if !prove {
        (0, "inventory")
    } else if verified {
        (0, "proved")
    } else if proved > 0 && !has("unverified") {
        (4, "partial")
    } else {
        (8, "incomplete")
    };

    if json {
        let mut value = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "scope": "cargo-target", "proof_scope": "standalone-source",
            "status": status, "exit_code": code,
            "project_verified": false, "verified": verified, "inventory_complete": complete,
            "replayed": proved,
            "build": context, "fingerprints": fingerprints,
            "modules": inventory.modules, "items": rows,
            "unresolved": inventory.unresolved,
            "summary": {
                "compiled": compiled, "excluded": excluded, "unsupported": unsupported,
                "unresolved": inventory.unresolved.len(), "selected": selected, "proved": proved,
            },
            "review": Review::proposed(&settings.identity, rows),
            "required": checks, "required_met": required.map(|_| required_met),
        });
        if prove {
            verificable::incremental::annotate(&mut value);
        }
        println!("{value}");
    } else {
        let id = &settings.identity;
        println!(
            "member={} package={} kind={} target={} root={} edition={} triple={} profile={} features={}",
            id.member,
            id.package,
            id.kind,
            id.target,
            settings.root,
            id.edition,
            settings.target_triple,
            settings.profile,
            settings.features.join(",")
        );
        println!("cfg={}", settings.cfg.join(" "));
        if let Some(ids) = fingerprints {
            println!(
                "source_sha256={} build_sha256={}",
                ids.source_sha256, ids.build_sha256
            );
        } else {
            println!("source_sha256=unavailable build_sha256=unavailable");
        }
        for row in rows {
            print!("{} {} {}:{}", row.status, row.name, row.file, row.line);
            if let Some(reason) = &row.reason {
                print!(" {reason}");
            }
            if let Some(goals) = &row.open_goals {
                print!(" {goals}");
            }
            if let Some(mode) = &row.mode {
                print!(" mode={mode} requires={}", row.requires.unwrap_or_default());
            }
            println!();
            if let Some(proof) = &row.proof {
                println!(
                    "  {} goals={} closed_by={} correspondence=proved replayed=true",
                    proof["name"].as_str().unwrap_or_default(),
                    proof["goals"],
                    proof["closed_by"].as_str().unwrap_or_default(),
                );
            }
        }
        for gap in &inventory.unresolved {
            println!("unresolved {} {}", gap.name, gap.reason);
        }
        for check in checks {
            println!("required {} {}", check.name, check.status);
        }
        println!(
            "{status} inventory_complete={complete} compiled={compiled} excluded={excluded} unsupported={unsupported} selected={selected} proved={proved}"
        );
        println!(
            "One Cargo target. Proofs cover standalone source selections only. project_verified=false"
        );
    }
    if code == 0 {
        Ok(())
    } else {
        Err((code, format!("inventory {status}")))
    }
}
