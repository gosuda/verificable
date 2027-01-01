//! Install an independent PR workflow. Do not change the manifest, tests or
//! registrations. The workflow runs the project's existing Cargo tests.
mod workflow;

use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::Path,
    process::Command,
};
use tempfile::NamedTempFile;

const PATH: &str = ".github/workflows/verificable-checks.yml";
const HELP: &str = "\
cargo verificable init --automation [--check] [--json] [--write]

Run at the Git and Cargo project or workspace root. Preview the complete
.github/workflows/verificable-checks.yml without writing. --write creates
only this workflow. Existing files must match byte for byte. --json returns
one report including the proposed workflow. No tests are registered or run.

Review before committing. These advisory GitHub pull request jobs run PR
build scripts and tests, including from forks, on GitHub-hosted Ubuntu.
They need a committed Cargo.lock and public dependencies. Do not give
these jobs secrets. A sample cannot prove a whole project.

By default, two jobs sample mutations and faults on added or edited Rust
lines under src/. --check runs one job with a shared 900-second budget.
It reports proofs, properties, simulations, faults and mutations separately.
Cargo tests and registered simulations cover the workspace. The workflow
does not install proof tools. Unavailable proofs stay visible as skipped.

All jobs use --incremental and report how many checks were reused. Only
same-repository PRs can restore and save successful results for the same
PR, base commit, platform, tool version and check. Forks run the full
sample without a shared cache. Each run validates its own report.";

type Failure = (u8, String);

fn input(reason: &str) -> Failure {
    (2, reason.into())
}

fn tool(error: io::Error) -> Failure {
    (3, format!("cannot prepare {PATH}: {error}"))
}

// A dangling link also occupies a name. Windows junctions can redirect a
// parent directory even when is_symlink() returns false.
fn inspect(path: &str) -> Result<Option<fs::Metadata>, Failure> {
    // Git records the directory entry's spelling. On a case-insensitive
    // checkout .GitHub/Workflows would resolve locally but fail on Linux.
    let (parent, expected) = path.rsplit_once('/').unwrap_or((".", path));
    for entry in fs::read_dir(parent).map_err(tool)? {
        let name = entry.map_err(tool)?.file_name();
        if name != expected
            && name
                .as_encoded_bytes()
                .eq_ignore_ascii_case(expected.as_bytes())
        {
            return Err((2, format!("conflicting capitalization at {path}")));
        }
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(tool(e)),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err((2, format!("refusing a reparse point at {path}")));
        }
    }
    if meta.is_symlink() {
        return Err((2, format!("refusing a symlink at {path}")));
    }
    Ok(Some(meta))
}

fn project() -> Result<(), Failure> {
    let git_root = "run init --automation at the root of a Git working tree";
    if !inspect(".git")?.is_some_and(|m| m.is_dir() || m.is_file()) {
        return Err(input(git_root));
    }
    // A linked worktree may have a regular .git file. Ask Git to confirm
    // that the current directory has an empty prefix in that working tree.
    let mut git = Command::new("git");
    verificable::Workspace::project_environment(&mut git);
    let git = git
        .args(["rev-parse", "--is-inside-work-tree", "--show-prefix"])
        .output()
        .map_err(|e| (3, format!("cannot run git rev-parse: {e}")))?;
    if !git.status.success() || !matches!(&git.stdout[..], b"true\n\n" | b"true\r\n\r\n") {
        return Err(input(git_root));
    }
    let cargo_root = "expected a Cargo project or workspace root with a valid Cargo.toml";
    if !inspect("Cargo.toml")?.is_some_and(|m| m.is_file()) {
        return Err(input(cargo_root));
    }
    verificable::Workspace::check_metadata_home().map_err(|e| (3, e.to_string()))?;
    let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    verificable::Workspace::project_environment(&mut cargo);
    let cargo = cargo
        .args([
            "metadata",
            "--no-deps",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
            "Cargo.toml",
        ])
        .output()
        .map_err(|e| (3, format!("cannot run cargo metadata: {e}")))?;
    if !cargo.status.success() {
        return Err(input(cargo_root));
    }
    let data: Value =
        serde_json::from_slice(&cargo.stdout).map_err(|_| (3, "invalid cargo metadata".into()))?;
    let root = data["workspace_root"]
        .as_str()
        .ok_or_else(|| input(cargo_root))?;
    if Path::new(root).canonicalize().map_err(tool)?
        != Path::new(".").canonicalize().map_err(tool)?
    {
        return Err(input(cargo_root));
    }
    Ok(())
}

fn existing(workflow: &str) -> Result<bool, Failure> {
    for parent in [".github", ".github/workflows"] {
        match inspect(parent)? {
            None => return Ok(false),
            Some(m) if m.is_dir() => {}
            _ => return Err((2, format!("expected a directory at {parent}"))),
        }
    }
    if inspect(".github/workflows/verificable-checks.yaml")?.is_some() {
        return Err(input("a verificable-checks.yaml workflow already exists"));
    }
    let Some(meta) = inspect(PATH)? else {
        return Ok(false);
    };
    if meta.is_file() && meta.len() == workflow.len() as u64 {
        let mut bytes = Vec::new();
        fs::File::open(PATH)
            .and_then(|file| file.take(meta.len() + 1).read_to_end(&mut bytes))
            .map_err(tool)?;
        if bytes == workflow.as_bytes() {
            return Ok(true);
        }
    }
    Err((2, format!("refusing to replace existing {PATH}")))
}

// Stage the complete bytes in the current directory. Never open the final
// name for writing, even if a competing writer appears after the preview.
#[cfg(unix)]
fn publish(staged: NamedTempFile) -> io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags, linkat, mkdirat, openat};
    use rustix::io::Errno;

    let root = fs::File::open(".")?;
    let directory = |parent: &fs::File, name: &str| -> io::Result<fs::File> {
        match mkdirat(parent, name, Mode::from_raw_mode(0o755)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        // Resolve exactly one component relative to an already open parent.
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        Ok(openat(parent, name, flags, Mode::empty())?.into())
    };
    let github = directory(&root, ".github")?;
    let workflows = directory(&github, "workflows")?;
    linkat(
        &root,
        staged.path().file_name().unwrap(),
        &workflows,
        "verificable-checks.yml",
        AtFlags::empty(),
    )?;
    Ok(())
}

#[cfg(not(unix))]
fn publish(staged: NamedTempFile) -> io::Result<()> {
    for dir in [".github", ".github/workflows"] {
        match fs::create_dir(dir) {
            Ok(()) => {}
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && matches!(inspect(dir), Ok(Some(m)) if m.is_dir()) => {}
            Err(e) => return Err(e),
        }
    }
    staged.persist_noclobber(PATH)?;
    Ok(())
}

fn execute(args: &[OsString], workflow: &str) -> Result<&'static str, Failure> {
    let mut write = false;
    let mut json = false;
    let mut check = false;
    for arg in args {
        match arg.to_str() {
            Some("--write") if !write => write = true,
            Some("--json") if !json => json = true,
            Some("--check") if !check => check = true,
            _ => return Err(input(HELP)),
        }
    }
    project()?;
    if existing(workflow)? {
        return Ok("unchanged");
    }
    if !write {
        return Ok("preview");
    }
    let mut staged = NamedTempFile::new_in(".").map_err(tool)?;
    staged.write_all(workflow.as_bytes()).map_err(tool)?;
    staged.as_file().sync_all().map_err(tool)?;
    publish(staged).map_err(tool)?;
    Ok("installed")
}

/// Accept only arguments after `init --automation`.
pub(crate) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{HELP}");
        return Ok(());
    }
    let check = args.iter().any(|arg| arg == "--check");
    let workflow = workflow::render(check);
    let result = execute(&args, &workflow);
    if args.iter().any(|arg| arg == "--json") {
        let (status, code) = match &result {
            Ok(status) => (*status, 0),
            Err((2, _)) => ("input_error", 2),
            Err((code, _)) => ("tool_error", *code),
        };
        let report = json!({
            "schema": "verificable.init.automation.v1", "command": "init", "mode": "automation",
            "version": env!("CARGO_PKG_VERSION"), "path": PATH, "status": status,
            "exit_code": code, "changed": status == "installed", "advisory": true,
            "verified": false, "file_verified": false,
            "workflow": result.as_ref().ok().map(|_| &workflow),
            "error": result.as_ref().err().and_then(|(_, reason)| reason.lines().next()),
        });
        println!("{report}");
    } else if let Ok(status) = result {
        if args.iter().any(|arg| arg == "--write") {
            println!("{PATH}: {status}.");
        } else {
            print!("{workflow}");
        }
    }
    result.map(|_| ())
}
