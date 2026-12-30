use std::{ffi::OsString, path::PathBuf, time::Duration};

pub(super) const HELP: &str = "\
cargo verificable inventory --trusted [--json] [--package NAME] [--lib | --bin NAME]
    [--target TRIPLE] [--features LIST] [--no-default-features] [--all-features]
    [--release] [--prove [--timeout SECONDS]] [--required FILE]

Run from a Cargo package or workspace with a current Cargo.lock. Select one
production library or binary, defaulting to the only choice. Use --package
for a virtual workspace with multiple members. Omit --target to build for
the host from rustc --print=host-tuple. Inventory stops if Cargo's rustc
reports a different host. Both the default and an explicit --target override
CARGO_BUILD_TARGET and Cargo's build.target setting. LIST is comma-separated.
--all-features replaces --features and --no-default-features.

--trusted permits Cargo, build scripts, procedural macros and your configured
tools to run with your permissions. Use only trusted workspaces, dependencies
and settings. Builds use --locked --offline in a temporary workspace copy.
Keep project sources and path dependencies inside the workspace. Symlinks,
parent settings and projects relying on VCS state are unsupported. The copy
excludes the root target directory and VCS metadata. Limits are 128 MiB and
20,000 files, with 2 MiB per source and 32 MiB across module visits.
Use scan FILE.rs for an offline file check without running Cargo.

Inspect module-level functions and methods of this one target. Exclusions use
rustc cfg and module ancestry. Generated items can make discovery incomplete.
--prove runs hax and Lean on eligible active source selections (Rust 2021 or
2024). The first proof may download dependencies. --timeout applies to each
proof run, default 2700 seconds. A replay covers the standalone source under
its reported assumptions, never the linked binary or the whole project.

Complete discovery reports two SHA-256 identifiers under fingerprints in JSON.
source_sha256 covers the exact module files parsed, including excluded modules.
Each entry in sources maps a workspace-relative path to its raw byte digest.
build_sha256 covers the member, package version, target, host, triple, profile,
effective features and cfg. Unrelated files, the checkout path, raw
environment records and feature request order stay out.

To recompute each SHA-256, hash compact UTF-8 JSON [tag, object] with sorted
keys. For tag verificable.inventory.source.v1 use fingerprints.sources.
For verificable.inventory.build.v1 use build without requested_features,
all_features, no_default_features, rustc_inputs and other_inputs.

Use public cfg flags. Custom string values must occur in inspected source
predicates. Paths in cfg values are unsupported. Incomplete discovery has
null fingerprints. These IDs describe one observation of a trusted build.
They cannot attest to dependencies, macro expansions or generated machine code.

To require proofs, inspect the review object in --json output. Keep at least
one entry in its targets array and save that object as FILE. Keep it outside
the proposed changes. Run --prove --required FILE for each feature set,
profile and target triple. The member, Cargo target, edition, names, modes and
header hashes must match. Each hash covers the original declaration from
its first attribute or signature through the opening brace. A body edit
changes the source ID and needs a fresh proof under the same header pin.
A previous report cannot supply proof evidence.
Without --prove, every required proof is missing.

Exit 0 for a complete inventory or successful proof check, 1 for open goals,
2 for invalid input, 3 for build or evidence errors, 4 for partial proofs,
8 for incomplete discovery or missing required proofs, 124 for proof timeout.";

#[derive(Default)]
pub(super) struct Options {
    pub package: Option<String>,
    pub lib: bool,
    pub bin: Option<String>,
    pub triple: Option<String>,
    pub features: Vec<String>,
    pub no_default_features: bool,
    pub all_features: bool,
    pub release: bool,
    pub prove: bool,
    pub timeout: Option<Duration>,
    pub required: Option<PathBuf>,
}

pub(super) fn valid_triple(triple: &str) -> bool {
    !triple.is_empty()
        && !triple.starts_with('-')
        && triple != "host-tuple"
        && !triple.ends_with(".json")
        && triple
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

impl Options {
    pub fn parse(args: Vec<OsString>) -> Result<Self, &'static str> {
        const USAGE: &str = "Invalid inventory arguments. See cargo verificable inventory --help.";
        let mut opts = Self::default();
        let (mut trusted, mut json) = (false, false);
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = || {
                args.next()
                    .and_then(|v| v.into_string().ok())
                    .filter(|v| {
                        !v.is_empty() && !v.starts_with('-') && !v.contains(char::is_control)
                    })
                    .ok_or(USAGE)
            };
            match arg.to_str().ok_or(USAGE)? {
                "--trusted" if !trusted => trusted = true,
                "--json" if !json => json = true,
                "--package" if opts.package.is_none() => opts.package = Some(value()?),
                "--lib" if !opts.lib && opts.bin.is_none() => opts.lib = true,
                "--bin" if !opts.lib && opts.bin.is_none() => opts.bin = Some(value()?),
                "--target" if opts.triple.is_none() => {
                    let triple = value()?;
                    if !valid_triple(&triple) {
                        return Err("Use a built-in target triple or omit --target for the host.");
                    }
                    opts.triple = Some(triple);
                }
                "--features" if opts.features.is_empty() && !opts.all_features => {
                    for feature in value()?.split(',') {
                        let feature = feature.trim();
                        if feature.is_empty()
                            || feature.starts_with('-')
                            || feature.contains(char::is_whitespace)
                        {
                            return Err("Use a comma-separated list of feature names.");
                        }
                        opts.features.push(feature.to_owned());
                    }
                }
                "--no-default-features" if !opts.no_default_features && !opts.all_features => {
                    opts.no_default_features = true;
                }
                "--all-features"
                    if !opts.no_default_features
                        && !opts.all_features
                        && opts.features.is_empty() =>
                {
                    opts.all_features = true;
                }
                "--release" if !opts.release => opts.release = true,
                "--prove" if !opts.prove => opts.prove = true,
                "--required" if opts.required.is_none() => opts.required = Some(value()?.into()),
                "--timeout" if opts.timeout.is_none() => {
                    let seconds = value()?.parse().ok().filter(|n| *n > 0).ok_or(USAGE)?;
                    opts.timeout = Some(Duration::from_secs(seconds));
                }
                _ => return Err(USAGE),
            }
        }
        if !trusted {
            return Err(
                "Inventory runs Cargo and build code. Supply --trusted only for a trusted project.",
            );
        }
        if !opts.prove && opts.timeout.is_some() {
            return Err("--timeout requires --prove.");
        }
        Ok(opts)
    }
}
