//! Cargo's JSON names the executable. Do not guess a path or run Cargo's
//! default test selection. The harness runs directly in an empty directory.
use super::{
    BTreeSet, Error, NAME, Path, PathBuf, Runner, SUFFIX, Suite, Value, fs, input, missing,
};
use crate::{
    Workspace, environment,
    process::{cargo_home, configure_build},
    settings,
    workspace::canonical,
};
use std::{
    env,
    ffi::OsStr,
    fs::File,
    process::{Command, Stdio},
};

pub(super) fn read(path: &Path) -> Result<String, Error> {
    let file = fs::symlink_metadata(path).map_err(|_| missing())?;
    if !file.is_file() || file.len() > 4 * 1024 * 1024 {
        return Err(missing());
    }
    Ok(fs::read_to_string(path)?)
}

pub(super) fn subject(exe: &Path, dir: &Path, threads: bool) -> Command {
    let mut cmd = Command::new(exe);
    cmd.current_dir(dir).env_clear().stdin(Stdio::null());
    for key in ["HOME", "USERPROFILE", "TMPDIR", "TMP", "TEMP"] {
        cmd.env(key, dir);
    }
    if cfg!(windows)
        && let Some(system) = env::var_os("SystemRoot")
    {
        cmd.env("SystemRoot", system);
    }
    // Only the scoped-thread adapter invokes rustc. Ordinary models and
    // test discovery never inherit the compiler environment.
    if threads {
        environment::thread_compiler(&mut cmd);
    }
    cmd
}

fn isolated(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    Workspace::project_environment(&mut cmd);
    cmd.stdin(Stdio::null());
    cmd
}

// huacnlee/cargo ignores both directory overrides even with sharing disabled.
// Detect it before building: it would also write into the caller's project.
// Keep any other selected Cargo, including an explicit CARGO wrapper.
fn cargo(runner: &Runner<'_>) -> Result<Command, Error> {
    const FORK: &str = "huacnlee/cargo ";
    let selected = PathBuf::from(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    // A wrapper may forward --version to a different Cargo or implement
    // only metadata and test. Keep the actual invocation in either case.
    let named_cargo = |path: &Path| {
        path.file_name().is_some_and(|name| {
            name == "cargo" || cfg!(windows) && name.eq_ignore_ascii_case("cargo.exe")
        })
    };
    if selected.is_relative() && selected.components().count() > 1 {
        return Ok(isolated(std::path::absolute(selected)?));
    }
    if !named_cargo(&selected)
        && !(selected.is_absolute() && selected.canonicalize().is_ok_and(|p| named_cargo(&p)))
    {
        return Ok(isolated(selected));
    }
    let probe = |program: &OsStr, args: &[&str]| {
        let stdout = runner.dir.join("probe.txt");
        let mut cmd = isolated(program);
        cmd.current_dir(runner.dir)
            .args(args)
            .stdout(File::create(&stdout)?)
            .stderr(Stdio::null());
        let status = runner.run_command(cmd, "dst-cargo", None)?;
        if !status.success() {
            return Err(Error::Tool {
                stage: "dst-cargo",
                status,
                diagnostic:
                    "cannot find Cargo for an isolated DST build in the active Rust toolchain"
                        .into(),
            });
        }
        read(&stdout)
    };
    match probe(selected.as_os_str(), &["--version"]) {
        Ok(version) if version.starts_with("cargo ") && version.contains(FORK) => {}
        // A failed version query does not identify a fork. Let the actual
        // build report its own error, even for a script named cargo.
        Ok(_) | Err(Error::Tool { .. }) => return Ok(isolated(selected)),
        Err(error) => return Err(error),
    }
    if runner.verbose {
        eprintln!(
            "[dst-cargo] huacnlee/cargo ignores --target-dir. Checking the active Rust toolchain"
        );
    }
    let root = probe(OsStr::new("rustc"), &["--print", "sysroot"])?;
    let cargo = Path::new(root.trim_end_matches(['\r', '\n']))
        .join("bin")
        .join(format!("cargo{}", env::consts::EXE_SUFFIX));
    if cargo.is_absolute() && cargo.is_file() {
        let version = probe(cargo.as_os_str(), &["--version"])?;
        if version.starts_with("cargo ") && !version.contains(FORK) {
            let mut cmd = isolated(&cargo);
            cmd.env("CARGO", cargo);
            return Ok(cmd);
        }
    }
    let reason = "DST needs Cargo shipped with the active Rust toolchain. huacnlee/cargo ignores --target-dir";
    if runner.verbose {
        eprintln!("[dst-cargo] {reason}");
    }
    Err(Error::Evidence(reason.into()))
}

impl Suite {
    pub(super) fn build(&self, runner: &Runner<'_>) -> Result<PathBuf, Error> {
        runner.remaining("dst-build")?;
        let home = cargo_home();
        settings::check_parents(runner.dir, home.as_deref())?;
        settings::check_home(home.as_deref(), false)?;
        let target = runner.dir.join("target");
        let stdout = runner.dir.join("cargo.json");
        let stderr = runner.dir.join("cargo.log");
        let mut cmd = cargo(runner)?;
        configure_build(&mut cmd, runner.dir);
        cmd.current_dir(runner.dir)
            .args([
                "test",
                "--no-run",
                "--test",
                NAME,
                "--frozen",
                "--message-format=json",
                "--package",
            ])
            .arg(&self.package)
            .arg("--manifest-path")
            .arg(&self.manifest)
            .arg("--target-dir")
            .arg(&target)
            .env("CARGO_INCREMENTAL", "0")
            .env("CARGO_PROFILE_TEST_DEBUG", "0")
            .stdout(File::create(&stdout)?)
            .stderr(File::create(&stderr)?);
        if runner.verbose {
            eprintln!(
                "[dst-build] cargo test --no-run --test {NAME} --frozen --package {}",
                self.package
            );
        }
        let status = runner.run_command(cmd, "dst-build", None)?;
        if !status.success() {
            if runner.verbose {
                eprint!("{}", read(&stderr)?);
                for line in read(&stdout)?.lines() {
                    if let Ok(message) = serde_json::from_str::<Value>(line)
                        && let Some(text) = message["message"]["rendered"].as_str()
                    {
                        eprint!("{text}");
                    }
                }
            }
            return Err(Error::Tool {
                stage: "dst-build",
                status,
                diagnostic: format!(
                    "cannot build {NAME} with --frozen. Check the lockfile, cached dependencies and test code with --verbose"
                ),
            });
        }
        let mut binary = None;
        let mut finished = false;
        for line in read(&stdout)?.lines() {
            let event: Value = serde_json::from_str(line).map_err(|_| missing())?;
            if finished {
                return Err(missing());
            }
            finished = event["reason"] == "build-finished" && event["success"] == true;
            if event["reason"] == "compiler-artifact"
                && event["package_id"] == self.id
                && event["target"]["name"] == NAME
                && event["target"]["kind"][0] == "test"
            {
                let src = event["target"]["src_path"].as_str().ok_or_else(missing)?;
                let exe = event["executable"].as_str().ok_or_else(missing)?;
                let path = canonical(Path::new(exe))?;
                if binary.is_some()
                    || event["profile"]["test"] != true
                    || Path::new(src) != self.path
                    || !path.starts_with(&target)
                    || !path.is_file()
                {
                    return Err(missing());
                }
                binary = Some(path);
            }
        }
        binary.filter(|_| finished).ok_or_else(missing)
    }

    pub(super) fn confirm(
        &self,
        runner: &Runner<'_>,
        exe: &Path,
        expected: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let list = runner.dir.join("list.txt");
        let mut cmd = subject(exe, runner.dir, false);
        cmd.args(["--list", "--format", "terse"])
            .stdout(File::create(&list)?)
            .stderr(Stdio::null());
        if !runner.run_command(cmd, "dst-list", None)?.success() {
            return Err(missing());
        }
        let mut actual = BTreeSet::new();
        for line in read(&list)?.lines() {
            if let Some(name) = line
                .strip_suffix(": test")
                .and_then(|n| n.strip_suffix(SUFFIX))
                && !actual.insert(name.to_owned())
            {
                return Err(missing());
            }
        }
        if actual != *expected {
            return Err(input(
                "compiled tests do not match direct top-level dst_test! declarations",
            ));
        }
        Ok(())
    }
}
