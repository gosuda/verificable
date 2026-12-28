#!/usr/bin/env bash
# GitHub-hosted Ubuntu x86_64 only. No system installs or default toolchain changes.
set -euo pipefail
cd "$RUNNER_TEMP"
mkdir -p bin
curl -fsSL --retry 3 https://github.com/pereq-dev/hax/releases/download/cargo-hax-v0.5.1/cargo-hax-x86_64-unknown-linux-gnu.tar.zst -o cargo-hax.tar.zst
echo '5ac30d212d682b9e4f83ae7de3611b03a9e1eb716a7c308909c166418e3941a9  cargo-hax.tar.zst' | sha256sum -c -
tar --zstd -xf cargo-hax.tar.zst -C bin cargo-hax
curl -fsSL --retry 3 https://github.com/leanprover/elan/releases/download/v4.5.0/elan-x86_64-unknown-linux-gnu.tar.gz -o elan.tar.gz
echo '797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4  elan.tar.gz' | sha256sum -c -
tar xzf elan.tar.gz elan-init
./elan-init -y --no-modify-path --default-toolchain none
echo "$RUNNER_TEMP/bin" >> "$GITHUB_PATH"
echo "$HOME/.elan/bin" >> "$GITHUB_PATH"
rustup toolchain install nightly-2026-11-25 --no-self-update --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
df -h .
