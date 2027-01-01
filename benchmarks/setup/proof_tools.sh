#!/usr/bin/env bash
# Use the same pinned distributions as the existing proof jobs.
set -euo pipefail
host=$1
base=$2
case "$host" in
  x86_64-unknown-linux-gnu) elan=797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4 ;;
  aarch64-unknown-linux-gnu) elan=bcbd317af7c5b6a14c55cbaa601045f4bd2513ec36ae38cc0764bd894e270695 ;;
  aarch64-apple-darwin) elan=168e74a381e01c4d6d322f04dc72ab08fec416cbfb3aaa7805f209231f61acf6 ;;
  *) exit 2 ;;
esac

bash ci/install-hax.sh "$base/bin"
(
  cd "$base"
  curl -fsSL --retry 3 "https://github.com/leanprover/elan/releases/download/v4.5.0/elan-$host.tar.gz" -o elan.tar.gz
  echo "$elan  elan.tar.gz" | shasum -a 256 -c -
  tar -xzf elan.tar.gz elan-init
  ./elan-init -y --no-modify-path --default-toolchain none
)
elan toolchain install "$ELAN_TOOLCHAIN"
lean --githash | grep -Fx '611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9'
cargo hax --version | grep -Fx 'commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39'
cargo hax tools install
for version in aeneas/build-cfd79c8 charon/nightly-2026.12.03; do
  grep -Fx 'checksum_verified = true' "$XDG_CACHE_HOME/hax/tools/$version/hax-metadata.toml"
done
