#!/usr/bin/env bash
set -euo pipefail
archive="$GITHUB_WORKSPACE/target/package/verificable-0.6.0.crate"
cargo package --locked
python3 ci/package.py "$archive" "$RUNNER_TEMP/consumer"
cd "$RUNNER_TEMP/consumer"
cargo init --bin --vcs none --edition 2024
if [[ $REGISTRY == true ]]; then
  # shellcheck source=ci/official_cargo.sh
  source "$GITHUB_WORKSPACE/ci/official_cargo.sh"
  cargo install --locked --root "$RUNNER_TEMP/install" --version '=0.6.0' verificable
  cargo add 'verificable@=0.6.0'
  grep -A3 '^name = "verificable"$' Cargo.lock | tee registry.txt
  grep -Fx 'version = "0.6.0"' registry.txt
  grep -Fx 'source = "registry+https://github.com/rust-lang/crates.io-index"' registry.txt
  checksum=$(shasum -a 256 "$archive" | cut -d' ' -f1)
  grep -Fx "checksum = \"$checksum\"" registry.txt
else
  tar -xzf "$archive" -C "$RUNNER_TEMP"
  candidate="$RUNNER_TEMP/verificable-0.6.0"
  cargo install --locked --root "$RUNNER_TEMP/install" --path "$candidate"
  cargo add --path "$candidate"
fi
cargo tree --locked --depth 1
echo "$RUNNER_TEMP/install/bin" >> "$GITHUB_PATH"
