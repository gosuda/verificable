//! Ask Cargo twice with the same target options. rustc --print=cfg ends
//! before compilation, so only the second invocation can supply dep-info.
use super::{
    Failure,
    cfg::Cfg,
    input,
    options::{Options, valid_triple},
    snapshot::Snapshot,
    tool,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use verificable::Workspace;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub member: String,
    pub package: String,
    pub kind: String,
    pub target: String,
    pub edition: String,
}

// Only the observed build settings participate in the build fingerprint.
// Command-line requests and input membership are reported separately.
#[derive(Serialize)]
pub(super) struct Settings {
    #[serde(flatten)]
    pub identity: Identity,
    version: String,
    pub root: String,
    crate_types: Vec<String>,
    pub target_triple: String,
    host: String,
    pub profile: &'static str,
    cargo_profile: CargoProfile,
    pub features: Vec<String>,
    build_script_cfg: Vec<String>,
    pub cfg: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Context {
    #[serde(flatten)]
    pub settings: Settings,
    requested_features: Vec<String>,
    all_features: bool,
    no_default_features: bool,
    rustc_inputs: Vec<String>,
    other_inputs: usize,
}

pub(super) struct Build {
    _workspace: Workspace,
    pub snapshot: Snapshot,
    pub context: Context,
    pub cfg: Cfg,
    pub files: BTreeSet<PathBuf>,
    pub shadowed_crates: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: Vec<String>,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    targets: Vec<Target>,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    path: Option<PathBuf>,
    rename: Option<String>,
    kind: Option<String>,
}

#[derive(Deserialize, PartialEq)]
struct Target {
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    edition: String,
    src_path: PathBuf,
}

impl Target {
    fn kind(&self) -> Option<&'static str> {
        match self.kind.first()?.as_str() {
            "bin" => Some("bin"),
            "lib" | "rlib" | "cdylib" | "dylib" | "staticlib" => Some("lib"),
            _ => None,
        }
    }
}

fn path_in(root: &Path, path: &Path) -> Result<String, Failure> {
    path.strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .map(|p| p.replace(std::path::MAIN_SEPARATOR, "/"))
        .ok_or_else(|| input("A selected path is outside the workspace."))
}

fn command(dir: &Path, out: &Path, program: OsString) -> Command {
    let mut cmd = Command::new(program);
    Workspace::project_environment(&mut cmd);
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .env("PWD", dir)
        .env("CARGO_TARGET_DIR", out)
        .env("CARGO_BUILD_TARGET_DIR", out)
        .env("CARGO_BUILD_BUILD_DIR", out)
        .env("CARGO_SHARED_DEPS", "0")
        .env("CARGO_SHARE_WORKSPACE_UNITS", "0");
    cmd
}

fn cargo(dir: &Path, out: &Path, subcommand: &str) -> Command {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = command(dir, out, cargo);
    // --trusted measures the selected project's build, including explicit
    // compiler wrappers. These do not apply to metadata or standalone proofs.
    if subcommand == "rustc" {
        for key in [
            "RUSTC",
            "CARGO_BUILD_RUSTC",
            "RUSTC_WRAPPER",
            "CARGO_BUILD_RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
    }
    cmd.arg(subcommand).args(["--locked", "--offline"]);
    cmd
}

fn output(cmd: &mut Command, stage: &'static str) -> Result<Vec<u8>, Failure> {
    Workspace::check_project_home().map_err(|e| tool(&e.to_string()))?;
    let output = cmd
        .output()
        .map_err(|_| tool("Cannot launch Cargo or rustc."))?;
    if !output.status.success() {
        // Cargo can quote source, build script output and environment values.
        return Err(tool(stage));
    }
    Ok(output.stdout)
}

fn host_tuple(bytes: &[u8]) -> Result<String, Failure> {
    let mut lines = std::str::from_utf8(bytes).map_err(|_| invalid())?.lines();
    match (lines.next(), lines.next()) {
        (Some(host), None) if valid_triple(host) => Ok(host.to_owned()),
        _ => Err(invalid()),
    }
}

// Cargo 1.89 passes --target host-tuple through literally. Omitting --target
// would let Cargo's build.target choose a different platform.
fn rustc_host(dir: &Path, out: &Path) -> Result<String, Failure> {
    let rustc = env::var_os("RUSTC")
        .or_else(|| env::var_os("CARGO_BUILD_RUSTC"))
        .unwrap_or_else(|| "rustc".into());
    let bytes = output(
        command(dir, out, rustc).arg("--print=host-tuple"),
        "Cannot determine the rustc host target.",
    )?;
    host_tuple(&bytes)
}

fn metadata(dir: &Path, out: &Path) -> Result<Metadata, Failure> {
    let bytes = output(
        cargo(dir, out, "metadata").args(["--no-deps", "--format-version", "1"]),
        "Cargo metadata failed. Check the manifest and offline dependencies.",
    )?;
    let meta: Metadata =
        serde_json::from_slice(&bytes).map_err(|_| tool("Invalid Cargo metadata."))?;
    for package in &meta.packages {
        if package
            .dependencies
            .iter()
            .filter_map(|d| d.path.as_ref())
            .any(|path| !path.starts_with(&meta.workspace_root))
        {
            return Err(input(
                "Path dependencies must be inside the copied workspace.",
            ));
        }
    }
    Ok(meta)
}

impl Metadata {
    fn select(&self, dir: &Path, opts: &Options) -> Result<(&Package, &Target), Failure> {
        let here = dir.join("Cargo.toml");
        let mut members = self
            .packages
            .iter()
            .filter(|p| self.workspace_members.contains(&p.id))
            .filter(|p| match &opts.package {
                Some(name) => name == &p.name,
                None => p.manifest_path == here || self.workspace_members.len() == 1,
            });
        let (Some(package), None) = (members.next(), members.next()) else {
            return Err(input("Select one workspace member with --package NAME."));
        };
        let mut targets = package.targets.iter().filter(|t| match t.kind() {
            Some("lib") => opts.bin.is_none(),
            Some("bin") => !opts.lib && opts.bin.as_ref().is_none_or(|b| b == &t.name),
            _ => false,
        });
        let (Some(target), None) = (targets.next(), targets.next()) else {
            return Err(input(
                "Select one production target with --lib or --bin NAME.",
            ));
        };
        Ok((package, target))
    }
}

#[derive(PartialEq)]
struct Artifact {
    features: Vec<String>,
    profile: CargoProfile,
    build_cfg: Vec<String>,
    shadowed_crates: BTreeSet<String>,
}

// Admit only the documented settings here. Never hash or print an opaque
// Cargo message, which can also contain paths and private build output.
#[derive(Deserialize, Serialize, PartialEq)]
struct CargoProfile {
    debug_assertions: bool,
    debuginfo: Value,
    opt_level: String,
    overflow_checks: bool,
    test: bool,
}

impl CargoProfile {
    fn valid(&self) -> bool {
        !self.test
            && matches!(self.opt_level.as_str(), "0" | "1" | "2" | "3" | "s" | "z")
            && (matches!(self.debuginfo.as_u64(), Some(0..=2))
                || matches!(
                    self.debuginfo.as_str(),
                    Some("line-directives-only" | "line-tables-only")
                ))
    }
}

fn invalid() -> Failure {
    tool("Missing, conflicting or invalid Cargo and rustc build evidence.")
}

fn strings(value: &Value) -> Result<Vec<String>, Failure> {
    serde_json::from_value(value.clone()).map_err(|_| invalid())
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort_unstable();
    values.dedup();
    values
}

fn artifact(
    bytes: &[u8],
    package: &Package,
    target: &Target,
    compiling: bool,
) -> Result<Artifact, Failure> {
    let mut found = None;
    let mut build_cfg = None;
    let mut finished = false;
    // A dependency can expose macros as std:: or core:: through either
    // a manifest rename or its library target name. Keep this local to discovery.
    let aliases: Vec<_> = package
        .dependencies
        .iter()
        .filter(|d| d.kind.is_none())
        .filter_map(|d| Some((d.rename.as_deref()?, d.path.as_deref())))
        .filter(|(name, _)| matches!(*name, "std" | "core"))
        .collect();
    let mut shadowed_crates = BTreeSet::new();
    for line in bytes.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
        let json: Value = serde_json::from_slice(line).map_err(|_| invalid())?;
        if finished {
            return Err(invalid());
        }
        if json["reason"] == "build-finished" {
            if json["success"] != true {
                return Err(invalid());
            }
            finished = true;
            continue;
        }
        if json["reason"] == "compiler-artifact"
            && (json["package_id"] != package.id || target.kind() == Some("bin"))
            && matches!(
                json["target"]["kind"][0].as_str(),
                Some("lib" | "rlib" | "dylib" | "proc-macro")
            )
        {
            if let Some(name @ ("std" | "core")) = json["target"]["name"].as_str() {
                shadowed_crates.insert(name.to_owned());
            }
            let dir = json["manifest_path"]
                .as_str()
                .and_then(|p| Path::new(p).parent());
            for &(name, path) in &aliases {
                if path.is_none() || dir.is_none() || path == dir {
                    shadowed_crates.insert(name.to_owned());
                }
            }
        }
        if json["package_id"] != package.id {
            continue;
        }
        if json["reason"] == "build-script-executed" {
            if build_cfg.replace(strings(&json["cfgs"])?).is_some() {
                return Err(invalid());
            }
        } else if json["reason"] == "compiler-artifact" {
            let actual: Target =
                serde_json::from_value(json["target"].clone()).map_err(|_| invalid())?;
            if &actual != target {
                continue;
            }
            let profile: CargoProfile =
                serde_json::from_value(json["profile"].clone()).map_err(|_| invalid())?;
            if found.is_some()
                || json["fresh"] != false
                || !profile.valid()
                || json["manifest_path"].as_str().map(Path::new) != Some(&package.manifest_path)
                || compiling
                    && !strings(&json["filenames"])?
                        .iter()
                        .any(|p| Path::new(p).is_file())
            {
                return Err(invalid());
            }
            found = Some((strings(&json["features"])?, profile));
        }
    }
    let (features, profile) = found.filter(|_| finished).ok_or_else(invalid)?;
    let has_script = package.targets.iter().any(|t| t.kind == ["custom-build"]);
    if has_script != build_cfg.is_some() {
        return Err(invalid());
    }
    Ok(Artifact {
        features: sorted(features),
        profile,
        build_cfg: sorted(build_cfg.unwrap_or_default()),
        shadowed_crates,
    })
}

// Rustc writes one empty rule per input. Reconcile these with the actual
// dependency rule, including paths containing escaped spaces. Never consume
// the optional environment records as file names.
fn dependencies(path: &Path, root: &Path) -> Result<BTreeSet<PathBuf>, Failure> {
    let data = fs::read_to_string(path).map_err(|_| invalid())?;
    let mut lines = data.lines();
    let rule = lines
        .next()
        .and_then(|s| s.split_once(": "))
        .ok_or_else(invalid)?
        .1;
    let inputs: Vec<_> = lines
        .take_while(|s| !s.starts_with('#'))
        .filter_map(|s| s.strip_suffix(':'))
        .collect();
    if inputs.is_empty() || inputs.join(" ") != rule {
        return Err(invalid());
    }
    inputs
        .into_iter()
        .map(|p| {
            root.join(p.replace("\\ ", " "))
                .canonicalize()
                .map_err(|_| invalid())
        })
        .collect()
}

impl Build {
    pub fn run(opts: &Options, required: Option<&Identity>) -> Result<Self, Failure> {
        let dir = env::current_dir().map_err(|_| input("Cannot open the current directory."))?;
        if !dir.join("Cargo.toml").is_file() {
            return Err(input("Run inventory in a directory with Cargo.toml."));
        }
        let workspace = Workspace::create(None)
            .map_err(|_| tool("Cannot create a private build directory."))?;
        let scratch = workspace.dir();
        let out = scratch.join("target");
        let original = metadata(&dir, &out)?;
        let relative = dir
            .strip_prefix(&original.workspace_root)
            .map_err(|_| input("Run inventory inside the workspace."))?;
        let snapshot = Snapshot::copy(original.workspace_root.clone(), scratch.join("project"))?;
        let cwd = snapshot.root.join(relative);
        let meta = metadata(&cwd, &out)?;
        if meta.workspace_root != snapshot.root {
            return Err(invalid());
        }
        let (package, target) = meta.select(&cwd, opts)?;
        let identity = Identity {
            member: path_in(&snapshot.root, &package.manifest_path)?,
            package: package.name.clone(),
            kind: target.kind().ok_or_else(invalid)?.to_owned(),
            target: target.name.clone(),
            edition: target.edition.clone(),
        };
        if required.is_some_and(|review| review != &identity) {
            return Err(input(
                "The reviewed member, target or edition differs from this build.",
            ));
        }
        let root = path_in(&snapshot.root, &target.src_path)?;
        let triple = match &opts.triple {
            Some(requested) => requested.clone(),
            None => rustc_host(&cwd, &out)?,
        };
        let run = |flags: &[String], compiling| {
            let mut cmd = cargo(&cwd, &out, "rustc");
            cmd.args([
                "--message-format=json",
                "--package",
                &package.name,
                "--target",
                &triple,
            ]);
            if identity.kind == "lib" {
                cmd.arg("--lib");
            } else {
                cmd.args(["--bin", &target.name]);
            }
            if !opts.features.is_empty() {
                cmd.arg("--features").arg(opts.features.join(","));
            }
            if opts.no_default_features {
                cmd.arg("--no-default-features");
            }
            if opts.all_features {
                cmd.arg("--all-features");
            }
            if opts.release {
                cmd.arg("--release");
            }
            let bytes = output(
                cmd.arg("--").args(flags),
                "cargo rustc failed. Check --locked --offline, features, target and build configuration.",
            )?;
            artifact(&bytes, package, target, compiling)
        };
        let cfg_path = scratch.join("cfg");
        let host_path = scratch.join("host");
        let probe = run(
            &[
                format!("--print=cfg={}", cfg_path.display()),
                format!("--print=host-tuple={}", host_path.display()),
            ],
            false,
        )?;
        // A script could restore changed files on its next invocation.
        snapshot.confirm()?;
        let host = host_tuple(&fs::read(host_path).map_err(|_| invalid())?)?;
        if opts.triple.is_none() && triple != host {
            return Err(tool(
                "The default target differs from the host reported by Cargo's rustc.",
            ));
        }
        let lines: Vec<_> = fs::read_to_string(cfg_path)
            .map_err(|_| invalid())?
            .lines()
            .map(str::to_owned)
            .collect();
        let cfg = Cfg::new(&lines, &probe.features).ok_or_else(invalid)?;
        let deps = scratch.join("inputs.d");
        let compiled = run(&[format!("--emit=dep-info={}", deps.display())], true)?;
        if compiled != probe {
            return Err(invalid());
        }
        let files = dependencies(&deps, &snapshot.root)?;
        let crate_root = target.src_path.canonicalize().map_err(|_| invalid())?;
        if !files.contains(&crate_root) || snapshot.relative(&crate_root).is_none() {
            return Err(invalid());
        }
        snapshot.confirm()?;
        let rustc_inputs = sorted(
            files
                .iter()
                .filter_map(|path| snapshot.relative(path))
                .collect(),
        );
        let settings = Settings {
            identity,
            version: package.version.clone(),
            root,
            crate_types: sorted(target.crate_types.clone()),
            target_triple: triple,
            host,
            profile: if opts.release { "release" } else { "dev" },
            cargo_profile: compiled.profile,
            features: compiled.features,
            build_script_cfg: sorted(cfg.script(&compiled.build_cfg).ok_or_else(invalid)?),
            cfg: sorted(cfg.lines()),
        };
        let context = Context {
            settings,
            requested_features: opts.features.clone(),
            all_features: opts.all_features,
            no_default_features: opts.no_default_features,
            other_inputs: files.len() - rustc_inputs.len(),
            rustc_inputs,
        };
        Ok(Self {
            _workspace: workspace,
            snapshot,
            context,
            cfg,
            files,
            shadowed_crates: compiled.shadowed_crates,
        })
    }
}
