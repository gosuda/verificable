#!/usr/bin/env bash
set -euo pipefail
root="$RUNNER_TEMP/subject"
mkdir "$root" "$root/src"
cp lean/input.toml "$root/Cargo.toml"
cp lean/input.lock "$root/Cargo.lock"
cp ci/method-lean/methods.rs "$root/src/lib.rs"
cd "$root"
cargo hax --version 2>&1 | tee version.log
grep -Fx 'version=0.5.1' version.log
grep -Fx 'commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39' version.log
cargo check --locked
cargo hax into lean
cmp src/lib.rs "$GITHUB_WORKSPACE/ci/method-lean/methods.rs"
cmp Cargo.lock "$GITHUB_WORKSPACE/lean/input.lock"
cd proofs/lean
test -s llbc/subject.llbc
grep -Fx leanprover/lean4:v4.36.0 lean-toolchain
grep -F 'rev = "build-cfd79c8"' lakefile.toml
grep -F 'rev = "v0.3.46"' lakefile.toml
cat Subject/Extraction.lean Subject/Extraction/{Types,Funs,Specs,ProofObligations}.lean
sha256sum Subject/Extraction/*.lean > extraction.sha256
