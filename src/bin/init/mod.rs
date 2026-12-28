mod cargo;

use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use verificable::{Mode, Scan, plan};

const MANIFEST: &str = "Cargo.toml";
const TEST: &str = "tests/verificable.rs";

fn test_source(
    file: &str,
    function: Option<&str>,
    expected: &[(String, Mode)],
    scan: &Scan,
) -> String {
    let scope = scan.scope;
    let conditional: Vec<_> = scan
        .targets
        .iter()
        .filter(|t| t.requires)
        .map(|t| &t.name)
        .collect();
    let pins: String = expected
        .iter()
        .map(|(name, mode)| {
            let mode = match mode {
                Mode::Contracts => "Contracts",
                Mode::PanicFreedom => "PanicFreedom",
            };
            format!("        ({name:?}, Mode::{mode}),\n")
        })
        .collect();
    format!(
        r#"extern crate verificable;
use verificable::{{Mode, Scope}};

#[test]
fn verify_source() -> Result<(), Box<dyn std::error::Error>> {{
    let file = {file:?};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    let source = std::fs::read_to_string(path)?;
    let expected = &[
        // Fail if a selected function disappears or loses its contract.
{pins}    ];
    // Only these targets had a requires clause when this test was registered.
    let conditional: &[&str] = &{conditional:?};
    let report = verificable::verify_pinned_scope(
        &source, {function:?}, expected, Scope::{scope:?}, conditional,
    )?;
    println!("verified {{expected:?}} in {{file}}\n{{report:#?}}");
    for target in &report.scan.targets {{
        if target.requires {{
            println!("{{}} {{}}", target.name, target.precondition);
        }}
    }}
    for proof in &report.theorems {{
        let closer = if proof.used_vrml() {{ "vrml" }} else {{ "hax_mvcgen" }};
        println!("{{}} goals={{}} closed_by={{closer}}", proof.name, proof.conditions);
    }}
    println!("replayed {{}} theorem(s)", report.theorems.len());
    Ok(())
}}
"#
    )
}

fn unchanged(path: &str, expected: &str) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() || fs::read(path)? != expected.as_bytes() {
        return Err(io::Error::other(format!(
            "refusing to replace an existing file or link at {path}"
        )));
    }
    Ok(())
}

fn create_test(contents: &str) -> io::Result<bool> {
    if Path::new("tests/verificable/main.rs").try_exists()? {
        return Err(io::Error::other(
            "tests/verificable/main.rs already defines this test target",
        ));
    }
    match fs::symlink_metadata(TEST) {
        Ok(_) => {
            unchanged(TEST, contents)?;
            return Ok(false);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut temp = NamedTempFile::new_in("tests")?;
    temp.write_all(contents.as_bytes())?;
    temp.persist_noclobber(TEST)?;
    Ok(true)
}

// Stage both copies beside Cargo.toml before replacing it. A failed Cargo
// check can then restore the original without allocating another file.
fn replace_manifest(original: &str, updated: &str) -> io::Result<NamedTempFile> {
    let permissions = fs::symlink_metadata(MANIFEST)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::other("Cargo.toml is read-only"));
    }
    let stage = |text: &str| -> io::Result<NamedTempFile> {
        let mut temp = NamedTempFile::new_in(".")?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().set_permissions(permissions.clone())?;
        Ok(temp)
    };
    let backup = stage(original)?;
    let replacement = stage(updated)?;
    unchanged(MANIFEST, original)?;
    replacement.persist(MANIFEST)?;
    Ok(backup)
}

fn install(contents: &str, original: &str, update: Option<&str>) -> io::Result<()> {
    let new_dir = match fs::create_dir("tests") {
        Ok(()) => true,
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata("tests")?.is_dir() =>
        {
            false
        }
        Err(e) => return Err(e),
    };
    let mut created = false;
    let result = (|| {
        created = create_test(contents)?;
        let backup = update
            .map(|new| replace_manifest(original, new))
            .transpose()?;
        if let Err(error) = cargo::confirm() {
            if let (Some(backup), Some(new)) = (backup, update) {
                unchanged(MANIFEST, new)?;
                backup.persist(MANIFEST)?;
            }
            return Err(io::Error::other(error));
        }
        Ok(())
    })();
    if result.is_err() {
        if created {
            unchanged(TEST, contents)?;
            fs::remove_file(TEST)?;
        }
        if new_dir {
            fs::remove_dir("tests")?;
        }
    }
    result
}

pub(super) fn register(input: &Path, function: Option<&str>) -> Result<(), String> {
    let meta =
        fs::symlink_metadata(MANIFEST).map_err(|e| format!("cannot read {MANIFEST}: {e}"))?;
    if !meta.is_file() {
        return Err("expected a regular Cargo.toml in the package directory".into());
    }
    let original =
        fs::read_to_string(MANIFEST).map_err(|e| format!("cannot read {MANIFEST}: {e}"))?;
    let update = cargo::manifest_change(&original)?;
    let root = Path::new(".").canonicalize().map_err(|e| e.to_string())?;
    let path = input
        .canonicalize()
        .map_err(|e| format!("cannot open {input:?}: {e}. Specify an existing Rust file"))?;
    let file = path
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .filter(|name| {
            name.ends_with(".rs") && Path::new(name) != Path::new(TEST) && path.is_file()
        })
        .ok_or("expected a UTF-8 Rust source file inside this package")?;
    #[cfg(windows)]
    let file = &file.replace('\\', "/");
    let source = fs::read_to_string(&path).map_err(|e| format!("cannot read {file:?}: {e}"))?;
    let expected = plan(&source, function).map_err(|e| e.to_string())?;
    let scan = verificable::scan(&source, function).map_err(|e| e.to_string())?;
    super::diagnostics(&scan);
    if scan.scope != verificable::Scope::File {
        super::describe(&scan);
    }
    install(
        &test_source(file, function, &expected, &scan),
        &original,
        update.as_deref(),
    )
    .map_err(|e| format!("cannot register {TEST}: {e}"))?;
    println!(
        "Registered {TEST} for {file:?} with {expected:?}. Run cargo test --test verificable -- --nocapture to see proof details."
    );
    Ok(())
}
