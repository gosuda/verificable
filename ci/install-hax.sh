#!/usr/bin/env bash
# Install the pinned prebuilt cargo-hax alone. Leave PATH and toolchains to the caller.
set -euo pipefail
if [[ $# != 1 || -z $1 || $1 == -* ]]; then
  echo "Usage: bash ci/install-hax.sh NEW_BIN_DIR" >&2
  exit 2
fi
dest=$1
if [[ -e "$dest" || -L "$dest" ]]; then
  echo "Choose a new directory. Refusing to write to $dest" >&2
  exit 2
fi

case "$(uname -sm)" in
  'Linux x86_64')
    host=x86_64-unknown-linux-gnu
    digest=5ac30d212d682b9e4f83ae7de3611b03a9e1eb716a7c308909c166418e3941a9 ;;
  'Linux aarch64')
    host=aarch64-unknown-linux-gnu
    digest=618e430d96a855bfa2fca1a68354c343e9931c5b9d623e29167ccdcb048ac8e3 ;;
  'Darwin arm64')
    host=aarch64-apple-darwin
    digest=fd7716eb410bcdf67b63e54da6857ba523f303c26c5f8fa9f8dcf0c06f91f9f1 ;;
  *) echo "Expected Linux GNU x86-64/arm64 or macOS arm64" >&2; exit 2 ;;
esac
if [[ $host == *-linux-gnu ]] && ! getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
  echo "The Linux binaries require glibc" >&2
  exit 2
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
(
  cd "$scratch"
  verify_archive() {
    if command -v sha256sum >/dev/null; then
      echo "$digest  hax.tar.zst" | sha256sum -c -
    else
      echo "$digest  hax.tar.zst" | shasum -a 256 -c -
    fi
  }
  # CI may supply a job-local copy. Check it against the same host pin.
  archive=${VERIFICABLE_HAX_ARCHIVE:-}
  if [[ -f "$archive" && ! -L "$archive" ]] && cp "$archive" hax.tar.zst && verify_archive; then
    echo "Reused checksum-verified cargo-hax archive for $host"
  else
    if [[ -e "$archive" ]]; then
      echo "Ignoring unusable cargo-hax archive. Downloading a fresh copy." >&2
    fi
    curl -fsSL --retry 3 "https://github.com/pereq-dev/hax/releases/download/cargo-hax-v0.5.1/cargo-hax-$host.tar.zst" -o hax.tar.zst
    verify_archive
    if [[ -n "$archive" && ! -e "$archive" && ! -L "$archive" ]]; then
      cp hax.tar.zst "$archive"
    fi
  fi
  zstd -dc hax.tar.zst | tar -xf - cargo-hax
)
mkdir -m 700 "$dest"
install -m 755 "$scratch/cargo-hax" "$dest/cargo-hax"
echo "Installed cargo-hax 0.5.1 for $host in $dest"
