#![cfg(unix)]
use std::{fs, path::Path, process::Command};

// An empty PATH isolates the check from the installed toolchain. The first
// Cargo command must never be attempted when an ancestor supplies settings.
fn run(home: &Path, tmp: &Path, keep: Option<&Path>, cargo_home: Option<&Path>) -> String {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cli.arg("verificable")
        .env_clear()
        .env("HOME", home)
        .env("TMPDIR", tmp)
        .env("PATH", "");
    if let Some(dir) = keep {
        cli.arg("--keep").arg(dir);
    }
    if let Some(dir) = cargo_home {
        cli.env("CARGO_HOME", dir);
    }
    let output = cli.arg("cases/plain.rs").output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn ancestor_settings_are_refused_for_scratch_and_retained_workspaces() {
    for (file, contents) in [
        (".cargo/config", "[profile.dev]\noverflow-checks = false\n"),
        (".cargo/config.toml", "[build]\nrustflags = []\n"),
        ("rust-toolchain", "stable\n"),
        ("rust-toolchain.toml", "[toolchain]\nchannel = 'stable'\n"),
    ] {
        let root = verificable::Workspace::create(None).unwrap();
        let project = root.dir().join("project");
        let tmp = project.join("nested");
        let keep = tmp.join("keep");
        fs::create_dir_all(project.join(".cargo")).unwrap();
        fs::create_dir(&tmp).unwrap();
        fs::write(project.join(file), contents).unwrap();

        for path in [None, Some(keep.as_path())] {
            let message = run(root.dir(), &tmp, path, None);
            assert!(message.contains(file), "{message}");
            assert!(message.contains("TMPDIR") && message.contains("--keep"));
            assert_eq!(tmp.read_dir().unwrap().count(), usize::from(path.is_some()));
            assert!(!keep.join("hax.log").exists());
        }
        assert!(keep.join("src/lib.rs").is_file());
        assert_eq!(fs::read_to_string(project.join(file)).unwrap(), contents);
    }
}

#[test]
fn the_users_cargo_home_is_distinct_from_a_project_configuration() {
    // This fixture supplies its own HOME. If your own Cargo settings are in a
    // parent of the workspace, set TMPDIR to a private directory elsewhere.
    let root = verificable::Workspace::create(None).unwrap();
    let cargo = root.dir().join(".cargo");
    let tmp = root.dir().join("tmp");
    fs::create_dir(&cargo).unwrap();
    fs::create_dir(&tmp).unwrap();
    fs::write(cargo.join("config.toml"), "[net]\noffline = true\n").unwrap();
    for home in [None, Some(cargo.as_path())] {
        let message = run(root.dir(), &tmp, None, home);
        assert!(message.contains("cannot start hax"), "{message}");
    }
    let message = run(root.dir(), &tmp, None, Some(&root.dir().join("elsewhere")));
    assert!(message.contains(".cargo/config.toml"), "{message}");
    assert_eq!(tmp.read_dir().unwrap().count(), 0);
}

#[test]
fn a_directory_that_others_can_change_never_holds_a_workspace() {
    use std::os::unix::fs::PermissionsExt;

    let root = verificable::Workspace::create(None).unwrap();
    let shared = root.dir().join("shared");
    fs::create_dir_all(shared.join(".cargo")).unwrap();
    fs::write(
        shared.join(".cargo/config.toml"),
        "[build]\nrustflags = []\n",
    )
    .unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();

    // Cargo reads the settings of every parent, so a private directory
    // inside the shared one is not enough.
    let nested = shared.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();

    for tmp in [&shared, &nested] {
        // Without --keep the run continues in the user's own cache directory.
        let message = run(root.dir(), tmp, None, None);
        assert!(message.contains("cannot start hax"), "{message}");
        let own = root.dir().join(".cache/verificable/work");
        assert_eq!(own.read_dir().unwrap().count(), 0);

        let message = run(root.dir(), tmp, Some(&tmp.join("keep")), None);
        let reason = format!("{} is writable by every user", shared.display());
        assert!(message.contains(&reason), "{message}");
        assert!(message.contains("--keep"), "{message}");
        assert!(!tmp.join("keep").exists());
    }
    assert_eq!(nested.read_dir().unwrap().count(), 0);
}

// Stand-ins for Cargo and rustup record their environment and arguments. They
// check what Verificable passes on without hax. ci/overflow.sh runs the same
// four routes and the replaced macro with the real tools and Lean.
const CARGO: &str = r#"#!/bin/sh
/usr/bin/env > "$HOME/record/$1-$2.env"
case "$1 $2" in
  'hax --version') echo version=0.5.1; echo commit=unknown ;;
  'hax into')
    /bin/mkdir -p proofs/lean/llbc
    echo 'leanprover/lean4:v4.36.0' > proofs/lean/lean-toolchain
    echo '{}' > proofs/lean/llbc/subject.llbc ;;
esac
"#;
const RUSTUP: &str = r#"#!/bin/sh
/usr/bin/env > "$HOME/record/rustup.env"
echo "$@" > "$HOME/record/rustup.args"
echo 'warning: a message from Cargo'
exec /usr/bin/sed "s|WORKSPACE|$PWD|" "$HOME/record/metadata.json"
"#;

struct Tools {
    root: verificable::Workspace,
}

impl Tools {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let root = verificable::Workspace::create(None).unwrap();
        for dir in ["bin", "tmp", "record", "home"] {
            fs::create_dir(root.dir().join(dir)).unwrap();
        }
        for (name, script) in [("cargo", CARGO), ("rustup", RUSTUP)] {
            let path = root.dir().join("bin").join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self { root }
    }

    fn package(&self, dir: &str, name: &str, source: Option<&str>) -> serde_json::Value {
        let manifest = self
            .root
            .dir()
            .join(dir)
            .join(format!("{name}-0.5.1/Cargo.toml"));
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        fs::write(&manifest, "").unwrap();
        serde_json::json!({
            "name": name, "version": "0.5.1", "source": source, "manifest_path": manifest,
        })
    }

    fn run(&self, macros: serde_json::Value, settings: &[(&str, &str)]) -> String {
        let crates_io = Some("registry+https://github.com/rust-lang/crates.io-index");
        let registry = "home/registry/src/index";
        let metadata = serde_json::json!({ "packages": [
            { "name": "subject", "version": "0.0.0", "source": null,
              "manifest_path": "WORKSPACE/Cargo.toml" },
            self.package(registry, "hax-lib", crates_io),
            macros,
            self.package(registry, "hax-lib-macros-types", crates_io),
        ]});
        let dir = self.root.dir();
        fs::write(dir.join("record/metadata.json"), format!("{metadata}\n")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .env_clear()
            .env("TMPDIR", dir.join("tmp"))
            .envs(settings.iter().copied())
            .env("HOME", dir)
            .env("CARGO_HOME", dir.join("home"))
            .env("PATH", dir.join("bin"))
            .args(["verificable", "cases/plain.rs"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    }
}

#[test]
fn caller_settings_never_reach_any_cargo_that_checks_or_extracts() {
    let tools = Tools::new();
    let off = "-Coverflow-checks=off";
    let macros = tools.package(
        "home/registry/src/index",
        "hax-lib-macros",
        Some("registry+https://github.com/rust-lang/crates.io-index"),
    );
    let message = tools.run(
        macros,
        &[
            ("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "false"),
            ("CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS", "false"),
            ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
            ("CARGO_PROFILE_DEV_INHERITS", "release"),
            ("CARGO_PROFILE_DEV_BUILD_OVERRIDE_OVERFLOW_CHECKS", "false"),
            ("CARGO_PROFILE_DEV_PACKAGE_SUBJECT_OVERFLOW_CHECKS", "false"),
            ("CARGO_BUILD_RUSTFLAGS", off),
            ("CARGO_ENCODED_RUSTFLAGS", off),
            ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", off),
            ("RUSTFLAGS", off),
            ("RUSTC_WRAPPER", "/nonexistent"),
        ],
    );
    // The dependency check passed. The empty extraction was refused next.
    assert!(message.contains("overflow-checks=true"), "{message}");
    let record = tools.root.dir().join("record");
    for (file, flags) in [
        ("hax---version.env", "-Coverflow-checks=yes"),
        ("check---locked.env", "-Coverflow-checks=yes"),
        ("hax-into.env", "-Coverflow-checks=yes"),
        ("rustup.env", "-Coverflow-checks=yes --cfg hax"),
    ] {
        let seen = fs::read_to_string(record.join(file)).unwrap();
        let mut seen: Vec<_> = seen
            .lines()
            .filter(|line| {
                line.starts_with("CARGO_PROFILE_")
                    || line.starts_with("RUSTC")
                    || line.split('=').next().unwrap().ends_with("RUSTFLAGS")
            })
            .collect();
        seen.sort_unstable();
        assert_eq!(
            seen,
            [
                "CARGO_PROFILE_DEV_OVERFLOW_CHECKS=true",
                "CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true",
                &format!("RUSTFLAGS={flags}"),
            ],
            "{file}"
        );
    }
    assert_eq!(
        fs::read_to_string(record.join("rustup.args")).unwrap(),
        "run nightly-2026-11-25 cargo metadata --locked --format-version 1 \
         --filter-platform host-tuple\n"
    );
}

// Another user of a shared temporary directory can add settings after a check
// and take them away before the next one. Each stand-in does exactly that around
// a real Cargo, so looking for such files more often would not help.
#[test]
fn settings_that_come_and_go_during_a_run_reach_no_cargo() {
    use std::os::unix::fs::PermissionsExt;

    const TOOL: &str = r#"#!/bin/sh
plant() { /bin/mkdir "$HOME/shared/.cargo" && echo 'not a setting' > "$HOME/shared/.cargo/config.toml"; }
clear() { /bin/rm "$HOME/shared/.cargo/config.toml" && /bin/rmdir "$HOME/shared/.cargo"; }
real() { "REAL_CARGO" metadata --no-deps --offline --format-version 1 2>&1; }
name="${0##*/}-$1-$2"
plant || exit 1
real > "$HOME/record/$name.seen"
echo $? > "$HOME/record/$name.status"
(cd "$HOME/shared/control" && real > "$HOME/record/$name.control") && exit 1
clear || exit 1
exec "$HOME/standins/${0##*/}" "$@"
"#;
    let tools = Tools::new();
    let dir = tools.root.dir();
    let shared = dir.join("shared");
    fs::create_dir_all(shared.join("control/src")).unwrap();
    fs::write(shared.join("control/src/lib.rs"), "").unwrap();
    fs::write(
        shared.join("control/Cargo.toml"),
        "[package]\nname = 'control'\nedition = '2024'\n",
    )
    .unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
    let standins = dir.join("standins");
    fs::rename(dir.join("bin"), &standins).unwrap();
    fs::create_dir(dir.join("bin")).unwrap();
    for name in ["cargo", "rustup"] {
        let path = dir.join("bin").join(name);
        fs::write(&path, TOOL.replace("REAL_CARGO", env!("CARGO"))).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    let crates_io = Some("registry+https://github.com/rust-lang/crates.io-index");
    let macros = tools.package("home/registry/src/index", "hax-lib-macros", crates_io);
    let message = tools.run(macros, &[("TMPDIR", shared.to_str().unwrap())]);
    // The stand-ins extract an empty crate, so the run ends after the last one.
    assert!(message.contains("overflow-checks"), "{message}");
    for name in [
        "cargo-hax---version",
        "cargo-check---locked",
        "cargo-hax-into",
        "rustup-run-nightly-2026-11-25",
    ] {
        let read = |kind| fs::read_to_string(dir.join(format!("record/{name}.{kind}"))).unwrap();
        assert!(read("control").contains("not a setting"), "{name}");
        assert_eq!(read("status"), "0\n", "{name}: {}", read("seen"));
    }
    assert!(!shared.join(".cargo").exists());
}

// With an empty tool cache, hax decides from its environment which Charon and
// Aeneas to install. ci/overflow.sh repeats this with the real cargo-hax.
#[test]
fn caller_settings_never_choose_the_extraction_tools() {
    let tools = Tools::new();
    let crates_io = Some("registry+https://github.com/rust-lang/crates.io-index");
    let macros = tools.package("home/registry/src/index", "hax-lib-macros", crates_io);
    let cache = tools.root.dir().join("empty-cache");
    fs::create_dir(&cache).unwrap();
    let cache = cache.to_str().unwrap();
    let kept = [
        ("HTTPS_PROXY", "http://proxy.invalid"),
        ("SSL_CERT_FILE", "/nonexistent/ca.pem"),
        ("XDG_CACHE_HOME", cache),
    ];
    let dropped = [
        ("AENEAS_OPTION", "1"),
        ("CHARON_ARGS", "{}"),
        ("DRIVER_HAX_FRONTEND_FULL_OPTS", "{}"),
        ("HAX_CORE_MODELS_EXTRACTION_MODE", "on"),
        ("HAX_ENGINE_BINARY", "/nonexistent"),
        ("HAX_RUST_ENGINE_BINARY", "/nonexistent"),
        ("HAX_TOOLS_MANIFEST", "/nonexistent"),
        ("HAX_TOOLS_READ_TIMEOUT_SECS", "1"),
        ("HAX_A_LATER_SETTING", "1"),
    ];
    tools.run(macros, &[&kept[..], &dropped[..]].concat());
    let record = tools.root.dir().join("record");
    for file in [
        "hax---version.env",
        "check---locked.env",
        "hax-into.env",
        "rustup.env",
    ] {
        let seen = fs::read_to_string(record.join(file)).unwrap();
        for (name, value) in kept {
            let line = format!("{name}={value}");
            assert!(seen.lines().any(|seen| seen == line), "{file}: {line}");
        }
        for (name, _) in dropped {
            assert!(!seen.contains(name), "{file}: {name}");
        }
    }
}

// src/environment.rs has the list. A name that is not on it must not reach a
// tool, whether or not Verificable knows what the tool does with it.
#[test]
fn a_command_gets_only_listed_variables_and_a_failure_names_the_others() {
    let settings = [
        ("LANG", "C"),
        ("NIX_LDFLAGS", "-L/nix"),
        ("RUSTUP_DIST_SERVER", "https://mirror.invalid"),
        ("A_LATER_SETTING", "private-value"),
        ("CARGO_BUILD_TARGET", "private-value"),
        ("LD_PRELOAD_LATER", "private-value"),
        ("RUSTC", "private-value"),
    ];
    let left_out = "A_LATER_SETTING, CARGO_BUILD_TARGET, LD_PRELOAD_LATER, RUSTC";
    let tools = Tools::new();
    let crates_io = Some("registry+https://github.com/rust-lang/crates.io-index");
    let macros = || tools.package("home/registry/src/index", "hax-lib-macros", crates_io);
    let message = tools.run(macros(), &settings);
    assert!(!message.contains("A_LATER_SETTING"), "{message}");
    let record = tools.root.dir().join("record");
    let seen = fs::read_to_string(record.join("hax---version.env")).unwrap();
    // The shell adds the last three itself.
    let mut names: Vec<_> = seen
        .lines()
        .map(|line| line.split('=').next().unwrap())
        .filter(|name| !["PWD", "SHLVL", "_"].contains(name))
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "CARGO_BUILD_BUILD_DIR",
            "CARGO_HOME",
            "CARGO_PROFILE_DEV_OVERFLOW_CHECKS",
            "CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS",
            "CARGO_TARGET_DIR",
            "CARGO_TERM_COLOR",
            "GIT_TERMINAL_PROMPT",
            "HOME",
            "LAKE_ARTIFACT_CACHE",
            "LAKE_CACHE_DIR",
            "LAKE_RESTORE_ARTIFACTS",
            "LANG",
            "LEAN_ABORT_ON_PANIC",
            "MATHLIB_NO_CACHE_ON_UPDATE",
            "NIX_LDFLAGS",
            "PATH",
            "RUSTFLAGS",
            "RUSTUP_DIST_SERVER",
            "TMPDIR",
        ]
    );

    let cargo = tools.root.dir().join("bin/cargo");
    fs::write(cargo, "#!/bin/sh\necho 'a tool failed' >&2\nexit 7\n").unwrap();
    let message = tools.run(macros(), &settings);
    assert!(message.contains("a tool failed"), "{message}");
    assert!(message.contains(left_out), "{message}");
    assert!(!message.contains("private-value"), "{message}");
}

#[test]
fn a_replaced_contract_macro_is_refused_before_reading_the_extraction() {
    let tools = Tools::new();
    let crates_io = Some("registry+https://github.com/rust-lang/crates.io-index");
    // Cargo reports a paths override without a source and a vendored copy as
    // crates.io. Neither was unpacked from an archive checked against the lock.
    for (dir, source) in [("override", None), ("vendor", crates_io)] {
        let message = tools.run(tools.package(dir, "hax-lib-macros", source), &[]);
        assert!(
            message.contains("cannot confirm the source of hax-lib-macros 0.5.1"),
            "{message}"
        );
        assert!(message.contains("paths") && message.contains("Registry mirrors"));
        assert!(!message.contains("overflow-checks"), "{message}");
    }
}
