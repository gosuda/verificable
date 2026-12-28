#!/usr/bin/env bash
# Ubuntu x86_64 only. No system installs or default toolchain changes.
set -euo pipefail
bash "$(dirname "$0")/install-hax.sh" "$RUNNER_TEMP/bin"
cd "$RUNNER_TEMP"
curl -fsSL --retry 3 https://github.com/leanprover/elan/releases/download/v4.5.0/elan-x86_64-unknown-linux-gnu.tar.gz -o elan.tar.gz
echo '797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4  elan.tar.gz' | sha256sum -c -
tar xzf elan.tar.gz elan-init
./elan-init -y --no-modify-path --default-toolchain none
echo "$RUNNER_TEMP/bin" >> "$GITHUB_PATH"
echo "${ELAN_HOME:-$HOME/.elan}/bin" >> "$GITHUB_PATH"
rustup toolchain install nightly-2026-11-25 --no-self-update --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
df -h .
