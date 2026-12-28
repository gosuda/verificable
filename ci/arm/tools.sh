#!/usr/bin/env bash
set -euo pipefail
host=$1
case "$host" in
  aarch64-unknown-linux-gnu)
    test "$(uname -sm)" = "Linux aarch64"
    hax=618e430d96a855bfa2fca1a68354c343e9931c5b9d623e29167ccdcb048ac8e3
    elan=bcbd317af7c5b6a14c55cbaa601045f4bd2513ec36ae38cc0764bd894e270695
    ;;
  aarch64-apple-darwin)
    test "$(uname -sm)" = "Darwin arm64"
    hax=fd7716eb410bcdf67b63e54da6857ba523f303c26c5f8fa9f8dcf0c06f91f9f1
    elan=168e74a381e01c4d6d322f04dc72ab08fec416cbfb3aaa7805f209231f61acf6
    ;;
  *) echo "Unsupported host $host" >&2; exit 1 ;;
esac
for tool in cc curl git python3 rustup shasum tar zstd; do command -v "$tool"; done
python3 -c 'import tomllib'
rustup toolchain install 1.100.1 --no-self-update --profile minimal
rustup toolchain install nightly-2026-11-25 --no-self-update --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
for toolchain in 1.100.1 nightly-2026-11-25; do
  rustup run "$toolchain" rustc -vV | grep -Fx "host: $host"
done

cd "$RUNNER_TEMP"
mkdir bin
curl -fsSL --retry 3 "https://github.com/pereq-dev/hax/releases/download/cargo-hax-v0.5.1/cargo-hax-$host.tar.zst" -o hax.tar.zst
echo "$hax  hax.tar.zst" | shasum -a 256 -c -
zstd -dc hax.tar.zst | tar -xf - -C bin cargo-hax
curl -fsSL --retry 3 "https://github.com/leanprover/elan/releases/download/v4.5.0/elan-$host.tar.gz" -o elan.tar.gz
echo "$elan  elan.tar.gz" | shasum -a 256 -c -
tar -xzf elan.tar.gz elan-init
export ELAN_HOME="$RUNNER_TEMP/elan"
export XDG_CACHE_HOME="$RUNNER_TEMP/cache/$host"
export RUSTUP_TOOLCHAIN=1.100.1
./elan-init -y --no-modify-path --default-toolchain none
export PATH="$RUNNER_TEMP/bin:$ELAN_HOME/bin:$PATH"
elan toolchain install leanprover/lean4:v4.36.0
elan run leanprover/lean4:v4.36.0 lean --version
elan run leanprover/lean4:v4.36.0 lean --githash | grep -Fx '611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9'
cargo hax --version 2>&1 | tee hax-version.txt
grep -Fx 'version=0.5.1' hax-version.txt
grep -Fx 'commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39' hax-version.txt
cd "$GITHUB_WORKSPACE"
cargo hax tools install
for version in aeneas/build-cfd79c8 charon/nightly-2026.12.03; do
  grep -Fx 'checksum_verified = true' "$XDG_CACHE_HOME/hax/tools/$version/hax-metadata.toml"
done
printf '%s\n' "$ELAN_HOME/bin" "$RUNNER_TEMP/bin" >> "$GITHUB_PATH"
printf '%s\n' "ELAN_HOME=$ELAN_HOME" "XDG_CACHE_HOME=$XDG_CACHE_HOME" "RUSTUP_TOOLCHAIN=$RUSTUP_TOOLCHAIN" >> "$GITHUB_ENV"
df -h .
