//! The programs that turn the Rust subject into Lean.
//!
//! cargo-hax compares its own archives with a checksum when it installs them,
//! and then runs whatever its cache has. Compare the installed programs with
//! the official ones before every extraction.
use crate::{
    Error,
    dependencies::sha256,
    process::Runner,
    workspace::{exposed, shared_cache},
};
use std::{fs, io, path::Path};

/// The path of each program below hax's cache, and its SHA-256.
pub(crate) type Tools<'a> = [(&'a str, &'a str)];

const CHARON: &str = "charon/nightly-2026.12.03/charon";
const DRIVER: &str = "charon/nightly-2026.12.03/charon-driver";
const AENEAS: &str = "aeneas/build-cfd79c8/aeneas";

/// The programs from the archives in the manifest of cargo-hax 0.5.1.
pub(crate) fn official(os: &str, arch: &str) -> &'static Tools<'static> {
    match (os, arch) {
        ("linux", "x86_64") => &[
            (
                CHARON,
                "34718ddbc46c2e8c2a7d28b4995320445d0919d453b7a769667ead922431c5ad",
            ),
            (
                DRIVER,
                "5e8fac6711b06ba8c59682846701b39fb0f6cddb4404685a8cf49db45c0ac75f",
            ),
            (
                AENEAS,
                "ae21901c7b181d7651e8e3ece46a242a60b76104e0cc0e7714b45c0650a9b5cf",
            ),
        ],
        ("linux", "aarch64") => &[
            (
                CHARON,
                "4eb16db11ed4234ba76bb736e3bc129ba87e92cc18331b7821083b98cd48c439",
            ),
            (
                DRIVER,
                "35efbd447a382f4719bb49ae433060148915406abe337312e690d2623aa91a12",
            ),
            (
                AENEAS,
                "c2ef3fdb8c209948ee2c14269e1397c770d75d08d2019047c032594c51825fb6",
            ),
        ],
        ("macos", "aarch64") => &[
            (
                CHARON,
                "d4b564e803dfdd8fec8597c486f18f4002a292d02cfea60c0e85916fb709e559",
            ),
            (
                DRIVER,
                "a26d2d2f9edee826926139ed4ec507a0e5cc6d6e8cc7a9a980cace887b447db6",
            ),
            (
                AENEAS,
                "060722987938f2cf506a557b0e6b91d6467d3966a738fe07e693fe20d88bd4e2",
            ),
            // The other programs link only to libraries of the system.
            (
                "aeneas/build-cfd79c8/libs/libgmp.10.dylib",
                "736b9d031bbbed10d7beeab9b8f357459c16b903c19754eaae16300816faaca8",
            ),
        ],
        _ => &[],
    }
}

/// Install missing programs, then refuse any that differ from `tools`. Nobody
/// else can change them afterwards, because the directory rules for workspaces
/// also apply to them.
pub(crate) fn check(runner: &Runner<'_>, root: &Path, tools: &Tools<'_>) -> Result<(), Error> {
    if tools.is_empty() {
        return Err(Error::Evidence(
            "hax 0.5.1 supports proofs only on Linux x86-64, Linux arm64 and macOS arm64".into(),
        ));
    }
    let base = shared_cache()?.join("hax/tools");
    if tools.iter().any(|(name, _)| !base.join(name).exists()) {
        runner.run(root, "tools", "cargo-hax", &["hax", "tools", "install"])?;
    }
    for (name, expected) in tools {
        runner.remaining("tools")?;
        let path = base.join(name);
        let version = name.split('/').take(2).collect::<Vec<_>>().join("/");
        let advice = format!(
            "Delete {}, so that hax installs it again",
            base.join(version).display()
        );
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let reason = format!("{} is missing. {advice}", path.display());
                return Err(Error::Evidence(reason));
            }
            Err(e) => return Err(e.into()),
        };
        if let Some(reason) = exposed(&path.canonicalize()?)? {
            return Err(Error::Evidence(format!(
                "{reason}, so another user could change the extraction tools. Remove that \
                 permission. {advice}"
            )));
        }
        if sha256(&bytes) != *expected {
            return Err(Error::Evidence(format!(
                "{} is not the program from the official hax 0.5.1 tools. {advice}",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_platform_has_a_checksum_for_each_program() {
        for (os, arch, count) in [
            ("linux", "x86_64", 3),
            ("linux", "aarch64", 3),
            ("macos", "aarch64", 4),
        ] {
            let tools = official(os, arch);
            assert_eq!(tools.len(), count, "{os} {arch}");
            for (name, checksum) in tools {
                assert!(checksum.len() == 64 && checksum.bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(name.starts_with("charon/") || name.starts_with("aeneas/"));
            }
        }
        let runner = Runner::for_test(Path::new("."));
        let none = check(&runner, Path::new("."), official("macos", "x86_64"));
        assert!(none.unwrap_err().to_string().contains("only on Linux"));
    }
}
