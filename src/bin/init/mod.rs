use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::Command,
};
use toml::{Table, Value};
use verificable::{Mode, verification_mode};

const TEST: &str = "tests/verificable.rs";
const ADD: &str = "expected a direct, non-optional dependency named verificable in this package. Run cargo add --dev verificable";

fn manifest(path: &Path) -> Result<Table, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    text.parse()
        .map_err(|e| format!("invalid {}: {e}", path.display()))
}

fn workspace_manifest() -> Result<Table, String> {
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "locate-project",
            "--workspace",
            "--offline",
            "--message-format",
            "plain",
        ])
        .output()
        .map_err(|e| format!("cannot locate Cargo workspace: {e}"))?;
    if !output.status.success() {
        return Err(format!("cannot resolve workspace dependency. {ADD}"));
    }
    let path = String::from_utf8(output.stdout).map_err(|_| "expected a UTF-8 workspace path")?;
    manifest(Path::new(path.trim_end()))
}

fn plain(spec: &Value) -> bool {
    spec.get("optional")
        .is_none_or(|v| v.as_bool() == Some(false))
        && spec
            .get("package")
            .is_none_or(|v| v.as_str() == Some("verificable"))
        && spec.get("artifact").is_none()
}

fn check_dependency(doc: &Table) -> Result<(), String> {
    let mut found = false;
    for dep in ["dev-dependencies", "dependencies"]
        .iter()
        .filter_map(|group| doc.get(*group)?.get("verificable"))
    {
        let workspace;
        let spec = if dep.get("workspace").is_some() {
            if dep.get("workspace").and_then(Value::as_bool) != Some(true) || !plain(dep) {
                return Err(ADD.into());
            }
            workspace = workspace_manifest()?;
            workspace
                .get("workspace")
                .and_then(|w| w.get("dependencies"))
                .and_then(|d| d.get("verificable"))
                .ok_or(ADD)?
        } else {
            dep
        };
        let source = spec.as_str().or_else(|| {
            ["version", "path", "git"]
                .iter()
                .find_map(|k| spec.get(*k)?.as_str())
        });
        if !plain(spec) || source.is_none_or(|s| s.trim().is_empty()) {
            return Err(ADD.into());
        }
        found = true;
    }
    if !found {
        return Err(ADD.into());
    }
    Ok(())
}

fn check_discovery(doc: &Table, package: &Table) -> Result<(), String> {
    let manual = doc.get("test").and_then(Value::as_array);
    let modern = matches!(
        package.get("edition").and_then(Value::as_str),
        Some("2018" | "2021" | "2024")
    );
    let enabled = package
        .get("autotests")
        .map_or(modern || manual.is_none(), |v| v.as_bool() == Some(true));
    if !enabled {
        return Err(
            "automatic test discovery is disabled or unclear. Set package.autotests = true".into(),
        );
    }
    if manual.is_some_and(|tests| {
        tests.iter().any(|test| {
            test.get("name").and_then(Value::as_str) == Some("verificable")
                || test
                    .get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|s| Path::new(s).ends_with(TEST))
        })
    }) {
        return Err(format!(
            "an explicit [[test]] already uses the name verificable or {TEST}"
        ));
    }
    Ok(())
}

fn test_source(file: &str, mode: Mode) -> String {
    // A test registered with functional contracts must never silently fall
    // back to checking only panic freedom after the last annotation is lost.
    let verify = match mode {
        Mode::Contracts => "verify_contracts",
        Mode::PanicFreedom => "verify",
    };
    format!(
        r#"extern crate verificable;

#[test]
fn verify_source() -> Result<(), Box<dyn std::error::Error>> {{
    let file = {file:?};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    let source = std::fs::read_to_string(path)?;
    let report = verificable::{verify}(&source)?;
    println!("verified {{file}}\n{{report:#?}}");
    println!("replayed {{}} theorem(s)", report.theorems.len());
    Ok(())
}}
"#
    )
}

fn install(contents: &str) -> io::Result<()> {
    match fs::create_dir("tests") {
        Ok(()) => {}
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata("tests")?.is_dir() => {}
        Err(e) => return Err(e),
    }
    if Path::new("tests/verificable/main.rs").try_exists()? {
        return Err(io::Error::other(
            "tests/verificable/main.rs already defines this test target",
        ));
    }
    match fs::symlink_metadata(TEST) {
        Ok(meta) if meta.is_file() && fs::read(TEST)? == contents.as_bytes() => return Ok(()),
        Ok(_) => {
            return Err(io::Error::other(
                "refusing to replace an existing file or link",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut temp = tempfile::NamedTempFile::new_in("tests")?;
    temp.write_all(contents.as_bytes())?;
    temp.persist_noclobber(TEST)?;
    Ok(())
}

pub(super) fn register(input: &Path) -> Result<(), String> {
    let doc = manifest(Path::new("Cargo.toml"))?;
    let package = doc
        .get("package")
        .and_then(Value::as_table)
        .ok_or_else(|| format!("run init from a package directory. {ADD}"))?;
    check_dependency(&doc)?;
    check_discovery(&doc, package)?;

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
    let mode = verification_mode(&source).map_err(|e| e.to_string())?;
    install(&test_source(file, mode)).map_err(|e| format!("cannot register {TEST}: {e}"))?;
    println!(
        "Registered {TEST} for {file:?} (mode={mode}). Run cargo test --test verificable -- --nocapture to see proof details."
    );
    Ok(())
}
