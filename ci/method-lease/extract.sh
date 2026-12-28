#!/usr/bin/env bash
set -euo pipefail
rev=9098554f5ec62c6db72dcb8cafdafacf28c2aa07
root="$RUNNER_TEMP/subject"
mkdir -p "$root/src"
cp lean/input.toml "$root/Cargo.toml"
cp lean/input.lock "$root/Cargo.lock"
cd "$root"
curl -fsSL --retry 3 "https://raw.githubusercontent.com/gosuda/bitcoin-rs/$rev/crates/storage/src/pruning/lease.rs" -o lease.rs
echo '3fc0b0642dfa7125bce2f00f52fa437549d3211bb8636f46335fd632b60d0d52  lease.rs' | sha256sum -c -
# Keep the original LeaseKind, LeaseEntry, LeaseEntry::floor and RetentionBudget.
# Other types in the same module also have a method named floor.
sed -n '40,52p;67,69p;80,86p' lease.rs > src/lib.rs
cat >> src/lib.rs <<'RUST'

#[hax_lib::ensures(|verificable_out| true)]
fn verificable_method_4c65617365456e747279_floor(verificable_self: LeaseEntry) -> u32 {
    verificable_self.floor()
}

#[hax_lib::ensures(|verificable_out| verificable_out == verificable_self.floor)]
fn floor_contract(verificable_self: LeaseEntry) -> u32 {
    LeaseEntry::floor(&verificable_self)
}
RUST
sha256sum src/lib.rs > source.sha256
cargo hax --version 2>&1 | tee version.log
grep -Fx 'version=0.5.1' version.log
grep -Fx 'commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39' version.log
cargo check --locked
# Only exclude formatting impls, keeping the types, method and hax postconditions.
cargo hax into lean --charon-args="--exclude 'crate::{impl core::fmt::Debug for _}'"
sha256sum -c source.sha256
cmp Cargo.lock "$GITHUB_WORKSPACE/lean/input.lock"
cd proofs/lean
test -s llbc/subject.llbc
grep -Fx leanprover/lean4:v4.36.0 lean-toolchain
grep -F 'rev = "build-cfd79c8"' lakefile.toml
grep -F 'rev = "v0.3.46"' lakefile.toml
cat Subject/Extraction.lean Subject/Extraction/{Types,Funs,Specs,ProofObligations}.lean
sha256sum Subject/Extraction/*.lean > extraction.sha256
grep -F 'def LeaseEntry.impl.floor ' Subject/Extraction/Funs.lean
test "$(grep -Fc 'LeaseEntry.impl.floor verificable_self' Subject/Extraction/Funs.lean)" = 2
test "$(grep -c '^theorem ' Subject/Extraction/ProofObligations.lean)" = 2
