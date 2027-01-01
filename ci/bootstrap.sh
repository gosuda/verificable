#!/usr/bin/env bash
# Use this checkout's binary and library. Never install Verificable into the
# toolchain we are testing or refresh a checked-in contract automatically.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $# -gt 1 || ( $# == 1 && $1 != --install-tools ) ]]; then
  echo 'Usage: bash ci/bootstrap.sh [--install-tools]' >&2
  exit 2
fi

if [[ $# == 1 ]]; then
  for tool in rustup elan cc git curl tar zstd; do
    if ! command -v "$tool" >/dev/null; then
      echo "Install $tool first. See the proof tool setup in README.md." >&2
      exit 3
    fi
  done
  tools=$(mktemp -d)
  trap 'rm -rf "$tools"' EXIT
  bash ci/install-hax.sh "$tools/bin"
  export PATH="$tools/bin:$PATH"
  export RUSTUP_TOOLCHAIN=1.100.1
  nightly="nightly-2026-11-25"
  export ELAN_TOOLCHAIN=leanprover/lean4:v4.36.0
  installed=$(rustup toolchain list)
  if ! grep -q '^1\.100\.1-' <<< "$installed"; then
    rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --no-self-update
  fi
  if ! grep -q "^$nightly-" <<< "$installed"; then
    rustup toolchain install "$nightly" --profile minimal --no-self-update
  fi
  components=$(rustup component list --toolchain "$nightly" --installed)
  for part in rustc-dev rust-src llvm-tools miri; do
    if ! grep -Eq "^${part}(-|$)" <<< "$components"; then
      rustup component add --toolchain "$nightly" "$part"
    fi
  done
  if ! elan toolchain list | grep -Eq '^leanprover/lean4:v4\.36\.0( |$)'; then
    elan toolchain install "$ELAN_TOOLCHAIN"
  fi
  # Check the installed build before doctor's short offline probes. The first
  # launch of a freshly unpacked cargo-hax can take several seconds on macOS.
  cargo hax --version 2>&1 | tee "$tools/hax-version.txt"
  if ! grep -Fxq 'version=0.5.1' "$tools/hax-version.txt" ||
     ! grep -Fxq 'commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39' "$tools/hax-version.txt"; then
    echo "Expected the pinned cargo-hax 0.5.1 build from ci/install-hax.sh." >&2
    exit 3
  fi
fi

local_cli=(cargo run --locked --bin cargo-verificable --)
"${local_cli[@]}" doctor
"${local_cli[@]}" init src/proof/evidence.rs
"${local_cli[@]}" update-reduced
cargo test --locked --no-fail-fast -- --show-output
