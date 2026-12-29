//! Cargo's JSON names the executable. Do not guess a path or run Cargo's
//! default test selection. The harness runs directly in an empty directory.
use super::{
    BTreeSet, Error, NAME, Path, PathBuf, Runner, SUFFIX, Suite, Value, fs, input, missing,
};
use crate::{environment, process::cargo_home, settings, workspace::canonical};
use std::{
    env,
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
    if let Some(system) = env::var_os("SystemRoot") {
        cmd.env("SystemRoot", system);
    }
    // Only the scoped-thread adapter invokes rustc. rustup proxies need the
    // original toolchain location after HOME is moved into the workspace.
    if threads {
        for key in [
            "PATH",
            "RUSTUP_TOOLCHAIN",
            "SDKROOT",
            "DEVELOPER_DIR",
            "LIBRARY_PATH",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let rustup = env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".rustup")));
        if let Some(home) = rustup {
            cmd.env("RUSTUP_HOME", home);
        }
    }
    cmd
}

impl Suite {
    pub(super) fn build(&self, runner: &Runner<'_>) -> Result<PathBuf, Error> {
        runner.remaining("dst-build")?;
        settings::check_parents(runner.dir, cargo_home().as_deref())?;
        let target = runner.dir.join("target");
        let stdout = runner.dir.join("cargo.json");
        let stderr = runner.dir.join("cargo.log");
        let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        environment::isolate(&mut cmd);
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
            .env("CARGO_BUILD_BUILD_DIR", &target)
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_INCREMENTAL", "0")
            .env("CARGO_PROFILE_TEST_DEBUG", "0")
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("RUSTFLAGS", "-Coverflow-checks=yes")
            .stdin(Stdio::null())
            .stdout(File::create(&stdout)?)
            .stderr(File::create(&stderr)?);
        if let Some(linker) = settings::linker() {
            cmd.env(
                linker,
                if cfg!(target_os = "macos") {
                    "/usr/bin/cc"
                } else {
                    "cc"
                },
            );
        }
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
