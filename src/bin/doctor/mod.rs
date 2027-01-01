//! Offline checks only. Never run a build, extraction, package fetch or proof.
use std::{env, ffi::OsStr, fs, path::Path};
#[cfg(unix)]
use std::{
    io::{Read, Seek},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const NIGHTLY: &str = "nightly-2026-11-25";
const LEAN: &str = "leanprover/lean4:v4.36.0";
const LEAN_REV: &str = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9";
const HAX_REV: &str = "commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39";
const RUST_FIX: &str = "rustup toolchain install 1.100.1 --profile minimal --no-self-update\n  export RUSTUP_TOOLCHAIN=1.100.1";
const NIGHTLY_FIX: &str = "rustup toolchain install nightly-2026-11-25 --profile minimal --no-self-update --component rustc-dev,rust-src,llvm-tools,miri";
const LEAN_FIX: &str =
    "export PATH=\"$HOME/.elan/bin:$PATH\"\n  elan toolchain install leanprover/lean4:v4.36.0";
const HAX_FIX: &str = "cargo install --locked --version '=0.5.1' cargo-hax";
const NO_PROOF: &str = "Local prerequisites only. No proof was run.";
const GCC_WARNING: &str = "\nwarning: cc on PATH is GCC. On macOS, binaries linked by GCC can abort \
    instead of catching Rust panics. Verificable uses /usr/bin/cc for its test programs.";

type Output = Result<String, &'static str>;

// A shared file avoids a pipe deadlock if a grandchild retains stdout.
// Never echo tool output: even a version command can print credentials.
#[cfg(unix)]
fn probe(dir: &Path, path: &OsStr, deadline: Instant, program: &str, args: &[&str]) -> Output {
    const MAX_OUTPUT: u64 = 64 * 1024;
    // Apple's command shims can open an installer when the developer tools
    // are absent. A standalone Git or C compiler does not need Xcode.
    #[cfg(target_os = "macos")]
    if matches!(program, "cc" | "git")
        && env::split_paths(path)
            .map(|dir| dir.join(program))
            .find(|file| executable(file))
            .is_some_and(|file| file.starts_with("/usr/bin"))
    {
        probe(dir, path, deadline, "xcode-select", &["-p"])?;
    }
    let end = deadline.min(Instant::now() + Duration::from_secs(3));
    if Instant::now() >= end {
        return Err("check timed out");
    }
    let mut output = tempfile::tempfile_in(dir).map_err(|_| "cannot capture output")?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", path)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("RUSTUP_NO_UPDATE_CHECK", "1")
        .env("CARGO_FORK_AUTO_UPDATE", "0")
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TERM_COLOR", "never")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|_| "cannot capture stdout")?)
        .stderr(output.try_clone().map_err(|_| "cannot capture stderr")?);
    for key in [
        "HOME",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "ELAN_HOME",
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if matches!(program, "lean" | "lake") || args.first() == Some(&"which") {
        cmd.env("ELAN_TOOLCHAIN", LEAN);
    }
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|_| "not found or cannot start")?;
    loop {
        let error = match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err("command failed"),
            Err(_) => "cannot wait for command",
            Ok(None) if Instant::now() >= end => "check timed out",
            Ok(None) if !output.metadata().is_ok_and(|m| m.len() <= MAX_OUTPUT) => {
                "too much output"
            }
            Ok(None) => {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let mut text = String::new();
    output.rewind().map_err(|_| "cannot rewind output")?;
    let size = output
        .take(MAX_OUTPUT + 1)
        .read_to_string(&mut text)
        .map_err(|_| "unreadable output")?;
    if size as u64 > MAX_OUTPUT {
        return Err("too much output");
    }
    Ok(text)
}

struct Checks<F> {
    probe: F,
    problems: Vec<String>,
    fixes: Vec<&'static str>,
}

impl<F: FnMut(&str, &[&str]) -> Output> Checks<F> {
    fn problem(&mut self, reason: String, fix: &'static str) {
        self.problems.push(reason);
        if !self.fixes.contains(&fix) {
            self.fixes.push(fix);
        }
    }

    fn check(
        &mut self,
        label: &str,
        cmd: &str,
        args: &[&str],
        valid: impl FnOnce(&str) -> bool,
        fix: &'static str,
    ) -> Option<String> {
        let reason = match (self.probe)(cmd, args) {
            Ok(text) if valid(&text) => return Some(text),
            Ok(_) => "version or installation mismatch",
            Err(e) => e,
        };
        self.problem(format!("{label} ({reason})"), fix);
        None
    }

    fn compiler(&mut self, os: &str, native: &'static str) -> &'static str {
        let cc = self.check(
            "C compiler",
            "cc",
            &["--version"],
            |s| !s.trim().is_empty(),
            native,
        );
        if os == "macos" && cc.as_deref().is_some_and(is_gcc) {
            GCC_WARNING
        } else {
            ""
        }
    }

    fn rust(&mut self, host: &str) {
        let Some(list) = self.check(
            "rustup",
            "rustup",
            &["toolchain", "list"],
            |_| true,
            "Install rustup from https://rustup.rs/ if missing.\n  export PATH=\"$HOME/.cargo/bin:$PATH\"\n  Rerun doctor to check stable Rust, the pinned nightly and cargo-hax.",
        ) else {
            return;
        };
        // Only call rustup proxies after checking the installed inventory.
        if has_active_toolchain(&list, host, env::var_os("RUSTUP_TOOLCHAIN").as_deref()) {
            self.check(
                "stable rustc >= 1.89",
                "rustc",
                &["--version"],
                |s| stable(s, "rustc"),
                RUST_FIX,
            );
            let cargo = self.check(
                "stable Cargo >= 1.89",
                "cargo",
                &["--version"],
                |s| stable(s, "cargo"),
                RUST_FIX,
            );
            if cargo.is_some() {
                self.check(
                    "cargo-hax 0.5.1",
                    "cargo",
                    &["hax", "--version"],
                    hax_version,
                    HAX_FIX,
                );
            }
        } else {
            self.problem(
                "No active Rust toolchain. Cargo and hax checks skipped.".into(),
                RUST_FIX,
            );
        }

        if !installed(&list, NIGHTLY, host) {
            self.problem(format!("Missing {NIGHTLY} for {host}"), NIGHTLY_FIX);
            return;
        }
        self.check(
            NIGHTLY,
            "rustup",
            &["run", NIGHTLY, "rustc", "--version"],
            |s| {
                s.starts_with("rustc ")
                    && s.split_whitespace()
                        .nth(1)
                        .is_some_and(|v| v.ends_with("-nightly"))
            },
            NIGHTLY_FIX,
        );
        if let Some(parts) = self.check(
            "nightly components",
            "rustup",
            &["component", "list", "--toolchain", NIGHTLY, "--installed"],
            |_| true,
            NIGHTLY_FIX,
        ) {
            let missing: Vec<_> = ["rustc-dev", "rust-src", "llvm-tools", "miri"]
                .into_iter()
                .filter(|part| {
                    !installed(&parts, part, host)
                        && !installed(&parts, &format!("{part}-preview"), host)
                })
                .collect();
            if !missing.is_empty() {
                self.problem(
                    format!("{NIGHTLY} missing {}", missing.join(", ")),
                    NIGHTLY_FIX,
                );
            }
        }
    }

    fn lean(&mut self) {
        let Some(list) = self.check(
            "elan",
            "elan",
            &["toolchain", "list"],
            |_| true,
            "Install elan from https://github.com/leanprover/elan if missing.",
        ) else {
            self.fixes.push(LEAN_FIX);
            return;
        };
        if !list
            .lines()
            .any(|line| line.split_whitespace().next() == Some(LEAN))
        {
            self.problem(format!("Missing {LEAN}"), LEAN_FIX);
            return;
        }
        // A bare elan proxy can otherwise download a missing toolchain.
        let Some(lean) = self.check(
            "Lean executable",
            "elan",
            &["which", "lean"],
            |s| Path::new(s.trim()).is_absolute() && executable(Path::new(s.trim())),
            LEAN_FIX,
        ) else {
            return;
        };
        let bin = Path::new(lean.trim())
            .parent()
            .expect("executable has a parent");
        self.check(
            "Lean 4.36.0 revision",
            "lean",
            &["--githash"],
            |s| s.trim() == LEAN_REV,
            LEAN_FIX,
        );
        self.check(
            "Lake for Lean 4.36.0",
            "lake",
            &["--version"],
            |s| s.starts_with("Lake version ") && s.contains("(Lean version 4.36.0)"),
            LEAN_FIX,
        );
        // leanchecker --help can replay the whole project. Check the files
        // shipped beside Lean, as used by lake env and Mathlib cache get.
        for tool in ["leanchecker", "leantar"] {
            if !executable(&bin.join(format!("{tool}{}", env::consts::EXE_SUFFIX))) {
                self.problem(format!("{LEAN} missing executable {tool}"), LEAN_FIX);
            }
        }
    }
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

fn installed(list: &str, name: &str, host: &str) -> bool {
    let full = format!("{name}-{host}");
    list.lines()
        .filter_map(|s| s.split_whitespace().next())
        .any(|item| item == name || item == full)
}

fn has_active_toolchain(list: &str, host: &str, selected: Option<&OsStr>) -> bool {
    list.lines().any(|line| {
        line.contains("(active")
            || match selected {
                None => line.contains("(default"),
                // rustup 1.27 marks Cargo's RUSTUP_TOOLCHAIN with (override),
                // sometimes after (default). Check the name on that same line.
                Some(name) => {
                    line.ends_with(" (override)")
                        && name
                            .to_str()
                            .is_some_and(|name| installed(line, name, host))
                }
            }
    })
}

fn stable(text: &str, tool: &str) -> bool {
    let mut words = text.split_whitespace();
    if words.next() != Some(tool) {
        return false;
    }
    let mut version = words
        .next()
        .unwrap_or_default()
        .split('.')
        .map(str::parse::<u32>);
    matches!((version.next(), version.next(), version.next(), version.next()),
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(_)), None) if (major, minor) >= (1, 89))
}

fn hax_version(text: &str) -> bool {
    let mut versions = text.lines().filter(|s| s.starts_with("version="));
    let mut commits = text.lines().filter(|s| s.starts_with("commit="));
    versions.next() == Some("version=0.5.1")
        && versions.next().is_none()
        && matches!(commits.next(), Some(HAX_REV | "commit=unknown"))
        && commits.next().is_none()
}

fn is_gcc(version: &str) -> bool {
    // GCC can report its name as cc, gcc-N or a target-prefixed driver.
    // Clang can mention a GCC installation later in its output.
    let banner = version.trim_start().lines().next().unwrap_or_default();
    let mut words = banner.split(|c: char| !c.is_ascii_alphabetic());
    !words.clone().any(|word| word.eq_ignore_ascii_case("clang"))
        && words.any(|word| word.eq_ignore_ascii_case("gcc"))
}

fn diagnose(
    os: &str,
    arch: &str,
    gnu: bool,
    probe: impl FnMut(&str, &[&str]) -> Output,
) -> Result<String, (u8, String)> {
    let mut checks = Checks {
        probe,
        problems: vec![],
        fixes: vec![],
    };
    let (host, native, curl) = match (os, arch, gnu) {
        ("linux", "x86_64" | "aarch64", true) => (
            if arch == "x86_64" {
                "x86_64-unknown-linux-gnu"
            } else {
                "aarch64-unknown-linux-gnu"
            },
            "On Ubuntu or Debian\n  sudo apt-get install git build-essential",
            "On Ubuntu or Debian\n  sudo apt-get install curl",
        ),
        ("macos", "aarch64", _) => (
            "aarch64-apple-darwin",
            "xcode-select --install",
            "Restore /usr/bin/curl on PATH.",
        ),
        ("windows", "x86_64", _) => {
            return Err((
                3,
                format!(
                    "{NO_PROOF}\nWindows x86_64 supports the native CLI, scan, init and library. \
                     To run proofs, use WSL with Linux Rust, Cargo and proof tools installed inside the Linux distribution. \
                     In WSL, run cargo install --locked --version ={} verificable, then cargo verificable doctor.",
                    env!("CARGO_PKG_VERSION")
                ),
            ));
        }
        _ => {
            // Intel Macs can run property tests, but have no pinned proof tools.
            let warning = if (os, arch) == ("macos", "x86_64") {
                checks.compiler(os, "xcode-select --install")
            } else {
                ""
            };
            return Err((
                3,
                format!(
                    "{NO_PROOF}\nUnsupported proof host {os} {arch}. Use Linux GNU x86_64 or arm64, or macOS arm64.{warning}"
                ),
            ));
        }
    };
    checks.check(
        "Git",
        "git",
        &["--version"],
        |s| s.starts_with("git version "),
        native,
    );
    let warning = checks.compiler(os, native);
    checks.check(
        "curl for the first Mathlib download",
        "curl",
        &["-q", "--version"],
        |s| s.starts_with("curl "),
        curl,
    );
    checks.rust(host);
    checks.lean();
    let summary = format!(
        "{NO_PROOF}\nHost {host}. Stable Rust 1.89+ is required. CI uses 1.100.1.{warning}"
    );
    if !checks.problems.is_empty() {
        return Err((
            3,
            format!(
                "{summary}\n{}\nRun installation commands only if authorized.\n  {}",
                checks.problems.join("\n"),
                checks.fixes.join("\n  ")
            ),
        ));
    }
    Ok(format!(
        "{summary}\nLocal checks passed for Git, cc, curl, Rust, {NIGHTLY} and its components, \
         cargo-hax 0.5.1, {LEAN}, Lake, leanchecker and leantar.\n\
         A first proof may download Charon, charon-driver, Aeneas and Lean packages and use several GB."
    ))
}

pub(super) fn run() -> Result<(), (u8, String)> {
    let os = env::consts::OS;
    let arch = env::consts::ARCH;
    let gnu = cfg!(target_env = "gnu");
    #[cfg(unix)]
    let result = {
        let dir = verificable::Workspace::create(None).map_err(|error| {
            (
                3,
                format!("{NO_PROOF}\ndoctor needs a private temporary directory. {error}"),
            )
        })?;
        let path = env::var_os("PATH").unwrap_or_default();
        let deadline = Instant::now() + Duration::from_secs(15);
        diagnose(os, arch, gnu, |program, args| {
            probe(dir.dir(), &path, deadline, program, args)
        })
    };
    #[cfg(not(unix))]
    let result = diagnose(os, arch, gnu, |_, _| Err("unsupported proof host"));
    println!("{}", result?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rustup_override_must_match_the_selected_toolchain() {
        let host = "x86_64-unknown-linux-gnu";
        let name = "1.100.1-x86_64-unknown-linux-gnu";
        let active = |list: &str, selected: Option<&str>| {
            has_active_toolchain(list, host, selected.map(OsStr::new))
        };
        for marker in [
            "(active)",
            "(active, default)",
            "(override)",
            "(default) (override)",
        ] {
            let list = format!("{name} {marker}");
            assert!(active(&list, Some(name)), "{list}");
            assert!(active(&list, Some("1.100.1")), "{list}");
        }

        let default = format!("{name} (default)");
        let legacy = format!("{default} (override)");
        assert!(active(&default, None));
        assert!(!active(&default, Some(name)));
        assert!(!active(&legacy, Some("1.100.10")));
        assert!(!active(&legacy, Some("1.100.1-aarch64-unknown-linux-gnu")));
        let other = format!("{default}\nnightly-{host} (override)");
        assert!(!active(&other, Some(name)));
    }

    #[test]
    fn versions_and_components_are_exact_without_requiring_the_ci_rust_version() {
        assert!(stable("rustc 1.89.0 (abcdef)", "rustc"));
        assert!(stable("cargo 1.100.1 (test)", "cargo"));
        for text in [
            "rustc 1.88.1",
            "rustc 1.90.0-nightly",
            "rustc 1.89",
            "cargo 1.89.0",
        ] {
            assert!(!stable(text, "rustc"));
        }
        assert!(hax_version(&format!("{HAX_REV}\nversion=0.5.1\n")));
        assert!(hax_version("version=0.5.1\ncommit=unknown"));
        for text in [
            "version=0.5.10\ncommit=unknown",
            "version=0.5.1\ncommit=foreign",
            "version=0.5.1\ncommit=unknown\ncommit=other",
            "version=0.5.1",
        ] {
            assert!(!hax_version(text));
        }
        let host = "x86_64-unknown-linux-gnu";
        assert!(installed(
            "rustc-dev-x86_64-unknown-linux-gnu",
            "rustc-dev",
            host
        ));
        assert!(!installed(
            "rustc-dev-aarch64-unknown-linux-gnu",
            "rustc-dev",
            host
        ));
        assert!(!installed("nightly-2026-11-250", NIGHTLY, host));
    }

    #[test]
    fn windows_requires_linux_tools_in_wsl_and_other_hosts_fail_closed() {
        let fail = |os, arch, gnu| {
            diagnose(os, arch, gnu, |_, _| panic!("unsupported host ran a tool")).unwrap_err()
        };
        let (code, message) = fail("windows", "x86_64", false);
        assert_eq!(code, 3);
        for word in ["WSL", "Linux Rust", "scan", "init", "No proof"] {
            assert!(message.contains(word));
        }
        assert!(message.contains(concat!("--version =", env!("CARGO_PKG_VERSION"))));
        assert_eq!(fail("linux", "x86_64", false).0, 3);
        assert_eq!(fail("macos", "unknown", false).0, 3);
    }

    #[test]
    fn intel_macs_check_only_cc_and_still_refuse_proofs() {
        for cc in ["cc (GCC) 15.2.0", "Apple clang version 21.0.0"] {
            let (code, message) = diagnose("macos", "x86_64", false, |program, args| {
                assert_eq!(program, "cc");
                assert_eq!(args, ["--version"]);
                Ok(cc.into())
            })
            .unwrap_err();
            assert_eq!(code, 3);
            assert!(message.contains("Unsupported proof host macos x86_64"));
            assert_eq!(message.contains("warning: cc"), cc.contains("GCC"));
        }
    }

    #[test]
    fn missing_managers_offer_setup_steps_without_calling_proxies() {
        let (code, message) = diagnose("linux", "aarch64", true, |program, _| {
            assert!(matches!(program, "git" | "cc" | "curl" | "rustup" | "elan"));
            Err("not found")
        })
        .unwrap_err();
        assert_eq!(code, 3);
        assert_eq!(
            message
                .matches("apt-get install git build-essential")
                .count(),
            1
        );
        assert!(message.contains("rustup.rs") && message.contains("$HOME/.cargo/bin"));
        assert!(message.contains("leanprover/elan") && message.contains(LEAN_FIX));
    }

    // A fixed transcript exercises the real inventory checks without running
    // the machine's proxies or changing global environment variables.
    #[cfg(unix)]
    fn fixture() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for name in ["lean", "leanchecker", "leantar"] {
            let file = dir.path().join(name);
            fs::write(&file, "").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    #[cfg(unix)]
    fn installed_tools(bin: &Path, program: &str, args: &[&str]) -> Output {
        Ok(match (program, args) {
            ("git", ["--version"]) => "git version 2.50",
            ("cc", ["--version"]) => "clang",
            ("curl", ["-q", "--version"]) => "curl 8.1",
            ("rustup", ["toolchain", "list"]) => "stable (active, default)\nnightly-2026-11-25",
            ("rustc", ["--version"]) => "rustc 1.89.0",
            ("cargo", ["--version"]) => "cargo 1.89.0",
            ("cargo", ["hax", "--version"]) => "version=0.5.1\ncommit=unknown",
            ("rustup", ["run", NIGHTLY, "rustc", "--version"]) => "rustc 1.101.0-nightly",
            ("rustup", ["component", "list", "--toolchain", NIGHTLY, "--installed"]) => {
                "rustc-dev\nrust-src\nllvm-tools-preview\nmiri"
            }
            ("elan", ["toolchain", "list"]) => "leanprover/lean4:v4.36.0 (default)",
            ("elan", ["which", "lean"]) => return Ok(bin.join("lean").display().to_string()),
            ("lean", ["--githash"]) => LEAN_REV,
            ("lake", ["--version"]) => "Lake version 5.0.0-src+611c117 (Lean version 4.36.0)",
            _ => panic!("unexpected command {program} {args:?}"),
        }
        .to_owned())
    }

    #[cfg(unix)]
    #[test]
    fn checks_three_native_hosts_without_starting_a_proof_or_install() {
        let tmp = fixture();
        for (os, arch) in [
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("macos", "aarch64"),
        ] {
            let report = diagnose(os, arch, os == "linux", |p, a| {
                installed_tools(tmp.path(), p, a)
            })
            .unwrap();
            assert!(report.contains("No proof was run"));
            assert!(!report.contains("verified "));
            assert!(!report.contains("replayed "));
            assert!(!report.contains("warning: cc"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn gcc_warns_only_on_macos_without_changing_the_result_or_printing_tool_output() {
        let tmp = fixture();
        let check = |os, cc: &str, missing_git| {
            diagnose(os, "aarch64", os == "linux", |p, a| match (p, a) {
                ("cc", ["--version"]) => Ok(format!("{cc}\nPRIVATE_VALUE")),
                ("git", _) if missing_git => Err("not found"),
                _ => installed_tools(tmp.path(), p, a),
            })
        };
        for banner in [
            "gcc (GCC) 15.2.0",
            "gcc-16 (Homebrew GCC 16.2.0) 16.2.0",
            "cc (Homebrew GCC 15.1.0) 15.1.0",
            "cc (MacPorts gcc14 14.2.0_1) 14.2.0",
        ] {
            let report = check("macos", banner, false).unwrap();
            assert!(report.contains("warning: cc on PATH is GCC"));
            assert!(report.contains("/usr/bin/cc"));
            assert!(report.contains("No proof was run"));
            assert!(!report.contains("PRIVATE_VALUE"));
            let linux = check("linux", banner, false).unwrap();
            assert!(!linux.contains("warning: cc"));
        }
        let clang = "Apple clang version 21.0.0\nSelected GCC installation: /usr/lib/gcc";
        assert!(
            !check("macos", clang, false)
                .unwrap()
                .contains("warning: cc")
        );
        let (code, message) = check("macos", "gcc (GCC) 15.2.0", true).unwrap_err();
        assert_eq!(code, 3);
        assert!(message.contains("warning: cc") && message.contains("Git (not found)"));
        assert!(!message.contains("PRIVATE_VALUE"));
    }

    #[cfg(unix)]
    #[test]
    fn missing_toolchains_do_not_trigger_proxies_or_downloads() {
        let (code, error) = diagnose("linux", "x86_64", true, |p, a| match (p, a) {
            ("rustup", ["toolchain", "list"]) => Ok("nightly-2026-11-24".into()),
            ("elan", ["toolchain", "list"]) => Ok("leanprover/lean4:v4.36.0-rc1 (default)".into()),
            ("git" | "cc" | "curl", _) => installed_tools(Path::new("."), p, a),
            _ => panic!("unexpected toolchain action {p} {a:?}"),
        })
        .unwrap_err();
        assert_eq!(code, 3);
        assert!(error.contains(NIGHTLY_FIX) && error.contains(LEAN_FIX));
    }

    #[cfg(unix)]
    #[test]
    fn reports_multiple_problems_without_reprinting_child_output() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = fixture();
        let dir = tmp.path();
        fs::remove_file(dir.join("leanchecker")).unwrap();
        fs::set_permissions(dir.join("leantar"), fs::Permissions::from_mode(0o600)).unwrap();
        let (code, error) = diagnose("linux", "aarch64", true, |p, a| match (p, a) {
            ("rustup", ["component", ..]) => Ok("rustc-dev\nrust-src\nllvm-tools".into()),
            ("cargo", ["hax", ..]) => Ok("PRIVATE_VALUE\nversion=0.5.0".into()),
            ("lean", _) => Ok("wrong-revision".into()),
            ("lake", _) => Ok("Lake version 5 (Lean version 4.36.0-rc1)".into()),
            _ => installed_tools(dir, p, a),
        })
        .unwrap_err();
        assert_eq!(code, 3);
        for word in [
            HAX_FIX,
            "missing miri",
            "Lean 4.36.0 revision",
            "Lake",
            "leanchecker",
            "leantar",
        ] {
            assert!(error.contains(word), "{error}");
        }
        assert!(!error.contains("PRIVATE_VALUE"));
    }

    #[cfg(unix)]
    #[test]
    fn probes_disable_auto_install_bound_output_and_kill_stalled_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = |ms, script: &str| {
            probe(
                tmp.path(),
                OsStr::new(""),
                Instant::now() + Duration::from_millis(ms),
                "/bin/sh",
                &["-c", script],
            )
        };
        assert_eq!(
            shell(
                3000,
                r#"echo "$RUSTUP_AUTO_INSTALL $CARGO_NET_OFFLINE" >&2"#
            )
            .unwrap(),
            "0 true\n"
        );
        assert_eq!(
            shell(3000, "printf '%66000s' x").unwrap_err(),
            "too much output"
        );
        assert_eq!(
            shell(100, "exec /bin/sleep 30").unwrap_err(),
            "check timed out"
        );
    }
}
