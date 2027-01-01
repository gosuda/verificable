//! What each command of the extraction receives from the caller.
//!
//! Stand-ins for the tools record their environment and arguments, so these
//! tests need neither hax nor Lean. The variables of a process cannot change
//! safely while other tests run, so each test starts this program again with
//! `child` as its only test and a complete environment of its own.
//! ci/overflow.sh covers the same routes with the real tools.
use super::{CRATES_IO, Edition, Pins, SubjectManifest, dependencies::sha256, extract};
use crate::{Workspace, process::Runner};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const CARGO: &str = r#"#!/bin/sh
/usr/bin/env > "$HOME/record/$1-$2.env"
case "$1" in fetch)
  /bin/cp "$HOME"/mirror/*.crate "$CARGO_HOME/registry/cache/index/"
  echo "requested with $CARGO_REGISTRIES_PRIVATE_TOKEN" >&2
  exec /bin/test ! -e "$HOME/mirror/broken" ;;
esac
"#;
const CARGO_HAX: &str = r#"#!/bin/sh
/usr/bin/env > "$HOME/record/$1-$2.env"
case "$2" in
  --version) echo version=0.5.1; echo commit=unknown ;;
  tools)
    /bin/mkdir -p "$XDG_CACHE_HOME"
    /bin/cp -R "$HOME/official/hax" "$XDG_CACHE_HOME/" ;;
  into)
    /bin/mkdir -p proofs/lean/llbc
    echo 'leanprover/lean4:v4.36.0' > proofs/lean/lean-toolchain
    echo '{}' > proofs/lean/llbc/subject.llbc ;;
esac
"#;
const RUSTUP: &str = r#"#!/bin/sh
/usr/bin/env > "$HOME/record/rustup.env"
echo "$@" > "$HOME/record/rustup.args"
echo 'warning: a message from Cargo'
exec /usr/bin/sed "s|WORKSPACE|$PWD|g" "$HOME/record/metadata.json"
"#;
// Every command that decides what the proof is about.
const RECORDS: [&str; 4] = [
    "hax---version.env",
    "check---locked.env",
    "hax-into.env",
    "rustup.env",
];
const ARCHIVES: &str = "home/registry/cache/index";
const CACHE: &str = ".cache/hax/tools";
const PROGRAMS: [&str; 3] = [
    "charon/v1/charon",
    "charon/v1/charon-driver",
    "aeneas/v2/aeneas",
];

/// Extract a file with the environment, lock and checksums from a test below.
#[test]
#[ignore = "the other tests in this file run it"]
fn child() {
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let read = |name| fs::read_to_string(home.join(name)).expect("run the other tests instead");
    let (lock, tools) = (read("lock"), read("tools"));
    let tools: Vec<_> = tools.lines().filter_map(|l| l.split_once(' ')).collect();
    let pins = Pins {
        lock: &lock,
        tools: &tools,
    };
    let workspace = Workspace::create(None).unwrap();
    let runner = Runner {
        dir: workspace.dir(),
        start: Instant::now(),
        timeout: Duration::from_secs(60),
        verbose: true,
        scratch: None,
    };
    let manifest = SubjectManifest::new(Edition::default()).unwrap();
    let error = extract(
        &runner,
        include_str!("../../cases/plain.rs"),
        false,
        &manifest,
        &pins,
    )
    .unwrap_err();
    fs::write(home.join("error"), error.to_string()).unwrap();
    for (from, to) in [("fetch.log", "fetch.log"), (".cargo/config.toml", "source")] {
        let _ = fs::copy(workspace.dir().join(from), home.join("record").join(to));
    }
}

struct Tools {
    root: Workspace,
}

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

impl Tools {
    fn new() -> Self {
        let root = Workspace::create(None).unwrap();
        let dir = root.dir();
        for name in ["bin", "tmp", "record", "mirror", ARCHIVES] {
            fs::create_dir_all(dir.join(name)).unwrap();
        }
        for (name, script) in [
            ("cargo", CARGO),
            ("cargo-hax", CARGO_HAX),
            ("rustup", RUSTUP),
        ] {
            executable(&dir.join("bin").join(name), script);
        }
        let mut lock = "version = 4\n[[package]]\nname = 'subject'\nversion = '0.0.0'\n".to_owned();
        for name in ["hax-lib", "hax-lib-macros", "hax-lib-macros-types"] {
            let id = format!("{name}-0.5.1");
            let archive = archive(&id, &format!("[package]\nname = '{name}'\n"));
            lock += &format!(
                "[[package]]\nname = '{name}'\nversion = '0.5.1'\nsource = '{CRATES_IO}'\n\
                 checksum = '{}'\n",
                sha256(&archive)
            );
            fs::write(dir.join(ARCHIVES).join(format!("{id}.crate")), archive).unwrap();
        }
        fs::write(dir.join("lock"), lock).unwrap();
        let mut checksums = String::new();
        for name in PROGRAMS {
            for base in [CACHE, "official/hax/tools"] {
                let path = dir.join(base).join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, name).unwrap();
            }
            checksums += &format!("{name} {}\n", sha256(name.as_bytes()));
        }
        fs::write(dir.join("tools"), checksums).unwrap();
        Self { root }
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.dir().join(name)).unwrap()
    }

    fn variables(&self, file: &str) -> Vec<String> {
        let record = self.read(&format!("record/{file}"));
        record.lines().map(str::to_owned).collect()
    }

    // The stand-ins extract an empty crate, so every run ends with an error.
    fn run(&self, settings: &[(&str, &str)]) -> String {
        self.run_with(unpacked("hax-lib-macros"), settings)
    }

    fn run_with(&self, macros: Value, settings: &[(&str, &str)]) -> String {
        let dir = self.root.dir();
        let metadata = json!({ "packages": [
            { "name": "subject", "version": "0.0.0", "source": null,
              "edition": "2024", "targets": [{ "edition": "2024" }],
              "manifest_path": "WORKSPACE/Cargo.toml" },
            unpacked("hax-lib"),
            macros,
            unpacked("hax-lib-macros-types"),
        ]});
        fs::write(dir.join("record/metadata.json"), format!("{metadata}\n")).unwrap();
        let output = Command::new(env::current_exe().unwrap())
            .env_clear()
            .env("TMPDIR", dir.join("tmp"))
            .envs(settings.iter().copied())
            .env("HOME", dir)
            .env("CARGO_HOME", dir.join("home"))
            .env("PATH", dir.join("bin"))
            .args(["--exact", "project::isolation::child"])
            .args(["--ignored", "--nocapture"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        // --verbose prints each command to stderr.
        let printed = String::from_utf8(output.stderr).unwrap();
        assert!(printed.contains("[hax] cargo-hax hax --version"));
        format!("{}\n{printed}", self.read("error"))
    }
}

fn archive(id: &str, manifest: &str) -> Vec<u8> {
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(manifest.len() as u64);
    header.set_mode(0o644);
    let path = format!("{id}/Cargo.toml");
    archive
        .append_data(&mut header, path, manifest.as_bytes())
        .unwrap();
    archive.into_inner().unwrap().finish().unwrap()
}

fn package(name: &str, source: Option<&str>, manifest: impl Into<PathBuf>) -> Value {
    json!({
        "name": name, "version": "0.5.1", "source": source, "manifest_path": manifest.into(),
    })
}

fn unpacked(name: &str) -> Value {
    let manifest = format!("WORKSPACE/cargo-home/vendor/{name}-0.5.1/Cargo.toml");
    package(name, Some(CRATES_IO), manifest)
}

#[test]
fn extraction_overrides_only_the_host_linker_and_drops_cc() {
    let tools = Tools::new();
    let message = tools.run(&[
        ("CC", "/nonexistent/cc"),
        (
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER",
            "/nonexistent/arm",
        ),
        (
            "CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER",
            "/nonexistent/intel",
        ),
        ("CARGO_TARGET_UNKNOWN_LINKER", "/nonexistent/other"),
    ]);
    assert!(message.contains("overflow-checks=true"), "{message}");
    let expected = crate::settings::linker().map(|(name, driver)| format!("{name}={driver}"));
    for file in RECORDS {
        let seen: Vec<_> = tools
            .variables(file)
            .into_iter()
            .filter(|line| line.starts_with("CC=") || line.contains("_LINKER="))
            .collect();
        assert_eq!(seen, expected.as_slice(), "{file}");
    }
}

#[test]
fn caller_settings_never_reach_any_cargo_that_checks_or_extracts() {
    let tools = Tools::new();
    let off = "-Coverflow-checks=off";
    let message = tools.run(&[
        ("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "false"),
        ("CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS", "false"),
        ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
        ("CARGO_PROFILE_DEV_INHERITS", "release"),
        ("CARGO_PROFILE_DEV_BUILD_OVERRIDE_OVERFLOW_CHECKS", "false"),
        ("CARGO_PROFILE_DEV_PACKAGE_SUBJECT_OVERFLOW_CHECKS", "false"),
        ("CARGO_BUILD_RUSTFLAGS", off),
        ("CARGO_BUILD_RUSTC_WRAPPER", "/nonexistent"),
        ("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "/nonexistent"),
        ("CARGO_ENCODED_RUSTFLAGS", off),
        ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", off),
        ("RUSTFLAGS", off),
        ("RUSTC", "/nonexistent"),
        ("RUSTC_WRAPPER", "/nonexistent"),
        ("RUSTC_WORKSPACE_WRAPPER", "/nonexistent"),
    ]);
    // The dependency check passed. The empty extraction was refused next.
    assert!(message.contains("overflow-checks=true"), "{message}");
    for file in RECORDS {
        let flags = match file {
            "rustup.env" => "-Coverflow-checks=yes --cfg hax",
            _ => "-Coverflow-checks=yes",
        };
        let mut seen = tools.variables(file);
        seen.retain(|line| {
            line.starts_with("CARGO_PROFILE_")
                || line.starts_with("CARGO_BUILD_RUSTC")
                || line.starts_with("RUSTC")
                || line.split('=').next().unwrap().ends_with("RUSTFLAGS")
        });
        seen.sort_unstable();
        assert_eq!(
            seen,
            [
                "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER=",
                "CARGO_BUILD_RUSTC_WRAPPER=",
                "CARGO_PROFILE_DEV_OVERFLOW_CHECKS=true",
                "CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true",
                "RUSTC_WORKSPACE_WRAPPER=",
                "RUSTC_WRAPPER=",
                &format!("RUSTFLAGS={flags}"),
            ],
            "{file}"
        );
    }
    assert_eq!(
        tools.read("record/rustup.args"),
        "run nightly-2026-11-25 cargo metadata --locked --format-version 1 \
         --filter-platform host-tuple\n"
    );
}

// Another user of a shared temporary directory can add settings after a check
// and take them away before the next one. Each stand-in does exactly that around
// a real Cargo, so looking for such files more often would not help.
#[test]
fn settings_that_come_and_go_during_a_run_reach_no_cargo() {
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
    fs::rename(dir.join("bin"), dir.join("standins")).unwrap();
    fs::create_dir(dir.join("bin")).unwrap();
    for name in ["cargo", "cargo-hax", "rustup"] {
        let script = TOOL.replace("REAL_CARGO", env!("CARGO"));
        executable(&dir.join("bin").join(name), &script);
    }

    let message = tools.run(&[("TMPDIR", shared.to_str().unwrap())]);
    assert!(message.contains("overflow-checks"), "{message}");
    for name in [
        "cargo-hax-hax---version",
        "cargo-check---locked",
        "cargo-hax-hax-into",
        "rustup-run-nightly-2026-11-25",
    ] {
        let read = |kind| tools.read(&format!("record/{name}.{kind}"));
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
    let cache = tools.root.dir().join("empty-cache");
    fs::create_dir(&cache).unwrap();
    let kept = [
        ("HTTPS_PROXY", "http://proxy.invalid"),
        ("SSL_CERT_FILE", "/nonexistent/ca.pem"),
        ("XDG_CACHE_HOME", cache.to_str().unwrap()),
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
    let message = tools.run(&[&kept[..], &dropped[..]].concat());
    assert!(message.contains("[tools] cargo-hax hax tools install"));
    assert!(message.contains("overflow-checks"), "{message}");
    for file in [&RECORDS[..], &["hax-tools.env"]].concat() {
        let seen = tools.variables(file);
        for (name, value) in kept {
            assert_eq!(
                seen.contains(&format!("{name}={value}")),
                file == "hax-tools.env" || name == "XDG_CACHE_HOME",
                "{file}: {name}"
            );
        }
        for (name, _) in dropped {
            assert!(!seen.iter().any(|v| v.contains(name)), "{file}: {name}");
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
    let left_out = "A_LATER_SETTING, CARGO_BUILD_TARGET, CARGO_HOME, LD_PRELOAD_LATER, RUSTC, RUSTUP_DIST_SERVER";
    let tools = Tools::new();
    let message = tools.run(&settings);
    assert!(!message.contains("A_LATER_SETTING"), "{message}");
    // The shell adds the first three itself, and the linker depends on the host.
    let linker = crate::settings::linker().map_or("_", |(name, _)| name);
    let mut seen = tools.variables("hax---version.env");
    seen.retain(|line| !["PWD", "SHLVL", "_", linker].contains(&line.split('=').next().unwrap()));
    let mut names: Vec<_> = seen
        .iter()
        .map(|line| line.split('=').next().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "CARGO_BUILD_BUILD_DIR",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
            "CARGO_BUILD_RUSTC_WRAPPER",
            "CARGO_HOME",
            "CARGO_NET_OFFLINE",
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
            "RUSTC_WORKSPACE_WRAPPER",
            "RUSTC_WRAPPER",
            "RUSTFLAGS",
            "TMPDIR",
            "XDG_CACHE_HOME",
        ]
    );

    let cargo = tools.root.dir().join("bin/cargo-hax");
    executable(&cargo, "#!/bin/sh\necho 'a tool failed' >&2\nexit 7\n");
    let message = tools.run(&settings);
    assert!(message.contains("a tool failed"), "{message}");
    assert!(message.contains(left_out), "{message}");
    assert!(!message.contains("private-value"), "{message}");
}

#[test]
fn a_replaced_contract_macro_is_refused_before_reading_the_extraction() {
    let tools = Tools::new();
    // Cargo reports a paths override without a source and a vendored copy as
    // crates.io. Neither was unpacked from an archive checked against the lock.
    for (dir, source) in [("override", None), ("vendor", Some(CRATES_IO))] {
        let dir = tools.root.dir().join(dir).join("hax-lib-macros-0.5.1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Cargo.toml"), "").unwrap();
        let macros = package("hax-lib-macros", source, dir.join("Cargo.toml"));
        let message = tools.run_with(macros, &[]);
        assert!(
            message.contains("cannot confirm the source of hax-lib-macros 0.5.1"),
            "{message}"
        );
        assert!(message.contains("unpacked from archives matching"));
        assert!(!message.contains("overflow-checks"), "{message}");
    }
}

// Only the download can use a private mirror. The later commands work offline
// with a Cargo home that has nothing but the crates from the lock.
#[test]
fn credentials_reach_only_the_download_and_never_the_output() {
    let tools = Tools::new();
    let dir = tools.root.dir();
    let download = [
        ("CARGO_REGISTRIES_PRIVATE_TOKEN", "private-value"),
        ("CARGO_REGISTRY_TOKEN", "private-value"),
        ("CARGO_HTTP_PROXY", "http://proxy.invalid"),
        ("CARGO_HTTP_CAINFO", "/tmp/test-ca"),
        ("CARGO_NET_OFFLINE", "false"),
        (
            "CARGO_REGISTRIES_PRIVATE_INDEX",
            "sparse+https://mirror.invalid/",
        ),
        ("CARGO_REGISTRIES_CRATES_IO_PROTOCOL", "sparse"),
        ("HTTPS_PROXY", "https://proxy.invalid"),
        ("SSL_CERT_FILE", "/tmp/test-ca"),
    ];
    let blocked = [
        ("CARGO_LOG", "trace"),
        ("CARGO_HTTP_DEBUG", "true"),
        ("CARGO_HTTP_LATER", "unlisted"),
        ("CARGO_NET_LATER", "unlisted"),
        ("CARGO_REGISTRIES_PRIVATE_CREDENTIAL_PROVIDER", "unlisted"),
        ("CARGO_REGISTRIES_PRIVATE_TOKEN_LATER", "unlisted"),
        ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
        ("CARGO_BUILD_RUSTC", "/nonexistent"),
        ("CARGO_ENCODED_RUSTFLAGS", "unlisted"),
        ("RUSTFLAGS", "unlisted"),
        ("RUSTC_WRAPPER", "/nonexistent"),
        ("GIT_CONFIG_COUNT", "1"),
        ("PRIVATE_BUILD_VALUE", "unlisted"),
    ];
    let settings = [&download[..], &blocked[..]].concat();
    let cached = tools.run(&settings);
    assert!(cached.contains("overflow-checks"), "{cached}");
    assert!(!cached.contains("[fetch]"), "{cached}");
    assert!(!dir.join("record/fetch---locked.env").exists());

    // Cargo asks the mirror for an archive that is not there yet.
    for entry in fs::read_dir(dir.join(ARCHIVES)).unwrap() {
        let path = entry.unwrap().path();
        fs::rename(&path, dir.join("mirror").join(path.file_name().unwrap())).unwrap();
    }
    fs::write(
        dir.join("home/config.toml"),
        "[source.crates-io]\nreplace-with = 'mirror'\n[source.mirror]\n\
         registry = 'sparse+https://mirror.invalid/'\n[registry]\n\
         global-credential-providers = ['cargo:token', 'cargo:macos-keychain']\n\
         [build]\nrustc-wrapper = '/nonexistent'\nrustflags = ['ignored']",
    )
    .unwrap();
    let message = tools.run(&settings);
    assert!(message.contains("overflow-checks"), "{message}");
    assert!(
        message.contains("[fetch] cargo fetch --locked"),
        "{message}"
    );
    let fetch = tools.variables("fetch---locked.env");
    assert!(fetch.contains(&"RUSTC_WRAPPER=".into()));
    assert!(fetch.contains(&"RUSTC_WORKSPACE_WRAPPER=".into()));
    assert!(fetch.contains(&"RUSTFLAGS=-Coverflow-checks=yes".into()));
    for (name, value) in download {
        assert!(fetch.contains(&format!("{name}={value}")), "{name}");
    }
    for (name, value) in blocked {
        assert!(!fetch.contains(&format!("{name}={value}")), "{name}");
    }
    assert!(fetch.contains(&format!("CARGO_HOME={}", dir.join("home").display())));
    // These would add the credentials to the output of Cargo.
    assert!(
        !fetch
            .iter()
            .any(|v| v.contains("LOG=") || v.contains("DEBUG="))
    );
    for file in RECORDS {
        let seen = tools.variables(file);
        assert!(seen.contains(&"CARGO_NET_OFFLINE=true".into()), "{file}");
        let home = seen.iter().find(|v| v.starts_with("CARGO_HOME=")).unwrap();
        assert!(home.ends_with("/cargo-home"), "{file}: {home}");
        for (name, value) in &settings {
            assert!(!seen.contains(&format!("{name}={value}")), "{file}: {name}");
        }
        assert!(!seen.iter().any(|v| v.contains("private-value")), "{file}");
    }
    assert_eq!(tools.read("record/fetch.log"), "requested with [removed]\n");
    let source = tools.read("record/source");
    assert!(
        source.contains("directory = \"cargo-home/vendor\""),
        "{source}"
    );

    fs::write(dir.join("mirror/broken"), "").unwrap();
    fs::remove_dir_all(dir.join(ARCHIVES)).unwrap();
    fs::create_dir(dir.join(ARCHIVES)).unwrap();
    let failed = tools.run(&settings);
    assert!(failed.contains("requested with [removed]"), "{failed}");
    for message in [cached, message, failed] {
        assert!(!message.contains("private-value"), "{message}");
    }

    // The start of the token falls just before the 16 KiB diagnostic tail.
    fs::remove_file(dir.join(ARCHIVES).join("hax-lib-0.5.1.crate")).unwrap();
    executable(
        &dir.join("bin/cargo"),
        "#!/bin/sh\nprintf '%s%16376s' \"$CARGO_REGISTRIES_PRIVATE_TOKEN\" end\nexit 1\n",
    );
    let failed = tools.run(&settings);
    assert!(failed.contains("[fetch] cargo fetch --locked"));
    assert!(failed.contains("end"));
    assert!(!failed.contains("value"));
    assert!(tools.read("record/fetch.log").starts_with("[removed]"));
}

#[test]
fn a_download_cannot_use_build_settings_in_the_callers_cargo_home() {
    let tools = Tools::new();
    let dir = tools.root.dir();
    let config = dir.join("home/config.toml");
    fs::write(&config, "[env]\nRUSTFLAGS = 'private-value'").unwrap();
    // A cache hit never asks Cargo to read this file.
    let cached = tools.run(&[]);
    assert!(cached.contains("overflow-checks"), "{cached}");
    fs::remove_file(dir.join(ARCHIVES).join("hax-lib-0.5.1.crate")).unwrap();
    for (setting, text) in [
        ("env", "[env]\nRUSTFLAGS = 'private-value'"),
        ("build.rustc", "[build]\nrustc = 'private-value'"),
        ("paths", "paths = ['private-value']"),
        ("include", "include = 'private-value'"),
        ("http.debug", "[http]\ndebug = true"),
        (
            "registry.credential-provider",
            "[registry]\ncredential-provider = 'private-value'",
        ),
        (
            "registry.credential-provider",
            "[registry]\ncredential-provider = ['cargo:token-from-stdout', 'private-value']",
        ),
        (
            "registries.mirror.credential-provider",
            "[registries.mirror]\ncredential-provider = ['private-value']",
        ),
        (
            "registry.global-credential-providers",
            "[registry]\nglobal-credential-providers = ['cargo:token', 'private-value']",
        ),
        (
            "credential-alias",
            "[credential-alias]\n'cargo:token' = 'private-value'",
        ),
        (
            "source.vendor.directory",
            "[source.crates-io]\nreplace-with = 'mirror'\n[source.mirror]\nreplace-with = 'vendor'\n\
             [source.vendor]\ndirectory = 'private-value'",
        ),
    ] {
        fs::write(&config, text).unwrap();
        let error = tools.run(&[]);
        assert!(
            error.contains(&format!("{} sets `{setting}`", config.display())),
            "{error}"
        );
        assert!(!error.contains("private-value"), "{error}");
        assert!(!dir.join("record/fetch---locked.env").exists());
    }
}

#[test]
fn an_archive_that_differs_from_the_lock_never_reaches_a_compiler() {
    let tools = Tools::new();
    let dir = tools.root.dir();
    let path = dir.join(ARCHIVES).join("hax-lib-macros-0.5.1.crate");
    fs::write(&path, archive("hax-lib-macros-0.5.1", "[package]\n")).unwrap();
    fs::copy(&path, dir.join("mirror/hax-lib-macros-0.5.1.crate")).unwrap();
    let message = tools.run(&[]);
    // Cargo itself would use this file without another look at the lock.
    let expected = format!("{} does not match the pinned checksum", path.display());
    assert!(message.contains(&expected), "{message}");
    assert!(message.contains("Delete this file"), "{message}");
    // Another missing archive must not hide a mismatch later in the lock.
    let first = "hax-lib-0.5.1.crate";
    fs::rename(
        dir.join(ARCHIVES).join(first),
        dir.join("mirror").join(first),
    )
    .unwrap();
    let message = tools.run(&[]);
    assert!(message.contains(&expected), "{message}");
    assert!(!dir.join("record/fetch---locked.env").exists());
    // Now only the mirror has the changed archive. A successful fetch
    // must pass the same check before the directory source is configured.
    fs::remove_file(&path).unwrap();
    let message = tools.run(&[]);
    assert!(message.contains(&expected), "{message}");
    assert!(dir.join("record/fetch---locked.env").exists());
    assert!(!dir.join("record/source").exists());
    for file in &RECORDS[1..] {
        assert!(!dir.join("record").join(file).exists(), "{file}");
    }
}

// cargo-hax itself runs whatever its cache has. ci/overflow.sh shows that with
// the real tools.
#[test]
fn only_the_official_extraction_tools_run() {
    let tools = Tools::new();
    let dir = tools.root.dir();
    let cache = dir.join(CACHE);
    let message = tools.run(&[]);
    assert!(message.contains("overflow-checks"), "{message}");
    assert!(!message.contains("[tools]"), "{message}");
    fs::remove_dir_all(&cache).unwrap();
    let message = tools.run(&[]);
    assert!(message.contains("overflow-checks"), "{message}");
    assert!(message.contains("[tools] cargo-hax hax tools install"));

    let refused = |reason: &str, version: &Path| {
        fs::remove_file(dir.join("record/hax-into.env")).unwrap();
        let message = tools.run(&[]);
        assert!(message.contains(reason), "{message}");
        let advice = format!(
            "Delete {}, so that hax installs it again",
            version.display()
        );
        assert!(message.contains(&advice), "{message}");
        assert!(!dir.join("record/hax-into.env").exists(), "{message}");
        // The advice is enough to go on.
        fs::remove_dir_all(version).unwrap();
        let message = tools.run(&[]);
        assert!(message.contains("overflow-checks"), "{message}");
    };
    for name in PROGRAMS {
        let path = cache.join(name);
        let version = path.parent().unwrap();
        fs::write(&path, "changed").unwrap();
        let reason = format!("{} is not the program from the official", path.display());
        refused(&reason, version);
    }
    let version = cache.join("charon/v1");
    fs::set_permissions(&version, fs::Permissions::from_mode(0o777)).unwrap();
    let reason = format!("{} is writable by every user", version.display());
    refused(&reason, &version);
    // cargo-hax takes any existing directory for a complete installation.
    executable(
        &dir.join("bin/cargo-hax"),
        &CARGO_HAX.replace(
            "/bin/cp -R",
            "[ -d \"$XDG_CACHE_HOME/hax/tools/aeneas/v2\" ] || /bin/cp -R",
        ),
    );
    let path = cache.join(PROGRAMS[2]);
    fs::remove_file(&path).unwrap();
    refused(
        &format!("{} is missing", path.display()),
        path.parent().unwrap(),
    );
}

// A container can run as root with the HOME of another user.
#[test]
fn a_cache_that_others_can_change_is_never_used() {
    let tools = Tools::new();
    let open = tools.root.dir().join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
    let cache = open.join("cache");
    // The run ends at the version, before it can use the home in the user file.
    let old = CARGO_HAX.replace("version=0.5.1", "version=0.5.0");
    executable(&tools.root.dir().join("bin/cargo-hax"), &old);
    tools.run(&[("XDG_CACHE_HOME", cache.to_str().unwrap())]);
    let seen = tools.variables("hax---version.env");
    let used = seen.iter().find(|v| v.starts_with("XDG_CACHE_HOME="));
    assert!(used.is_none_or(|v| !v.contains("open")), "{used:?}");
    assert!(!cache.exists());
}
