#!/usr/bin/env bash
# Run on either Mac architecture with Homebrew GCC or MACOS_GCC=/path/to/gcc.
set -euo pipefail
case "$(uname -sm)" in
  'Darwin arm64') host=aarch64-apple-darwin ;;
  'Darwin x86_64') host=x86_64-apple-darwin ;;
  *) echo 'Expected macOS arm64 or x86_64' >&2; exit 1 ;;
esac

gcc=${MACOS_GCC:-}
if [[ -z $gcc ]]; then
  for driver in /opt/homebrew/bin/gcc-[0-9]* /usr/local/bin/gcc-[0-9]* \
                /opt/homebrew/opt/gcc*/bin/gcc-[0-9]* /usr/local/opt/gcc*/bin/gcc-[0-9]*; do
    if [[ -x $driver ]]; then gcc=$driver; break; fi
  done
fi
if [[ $gcc != /* || ! -x $gcc ]]; then
  echo 'Set MACOS_GCC to the absolute path of an installed GCC' >&2
  exit 1
fi

repo=$(cd "$(dirname "$0")/.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/verificable-macos.XXXXXXXX")
trap 'rm -r "$work"' EXIT
# Apple's /usr/bin/gcc is Clang and also defines __GNUC__.
mkdir "$work/bin"
ln -s "$gcc" "$work/bin/cc"
"$work/bin/cc" --version
"$work/bin/cc" -dM -E -x c /dev/null > "$work/macros"
if ! grep -q '^#define __GNUC__ ' "$work/macros" || grep -q '^#define __clang__ ' "$work/macros"; then
  echo "Expected GNU GCC, got $gcc" >&2
  exit 1
fi

export RUSTUP_TOOLCHAIN=1.100.1 RUSTUP_AUTO_INSTALL=0 VERIFICABLE_INCREMENTAL=off
sysroot=$(rustup run "$RUSTUP_TOOLCHAIN" rustc --print sysroot)
export CARGO_TARGET_DIR="$work/target" CARGO_BUILD_BUILD_DIR="$work/target"
export PATH="$sysroot/bin:$CARGO_TARGET_DIR/debug:/usr/bin:/bin:$PATH"
cd "$repo"
cargo --version | grep -Fx 'cargo 1.100.1 (3acc79c0c 2026-11-05)'
rustc -vV | grep -Fx "host: $host"
cargo build --locked --bin cargo-verificable

# Only shadow cc. The Nix and Homebrew tool directories may also contain Cargo.
export PATH="$work/bin:$PATH:${CARGO_HOME:-$HOME/.cargo}/bin"
test "$(command -v cargo)" = "$sysroot/bin/cargo"
test "$(command -v cargo-verificable)" = "$CARGO_TARGET_DIR/debug/cargo-verificable"
test "$(command -v cc)" = "$work/bin/cc"

cargo new --quiet --edition 2024 --vcs none --lib "$work/consumer"
cd "$work/consumer"
cp "$repo/Cargo.lock" .
cargo add --offline --dev --path "$repo"
# Keep the outer Cargo test harness independent of the generated program.
mkdir .cargo
printf '[target.%s]\nlinker = "/usr/bin/cc"\n' "$host" > .cargo/config.toml
cat > src/lib.rs <<'RUST'
pub fn total(items: &[u8]) -> u32 {
    let mut sum = 0u32;
    for i in items {
        sum += u32::from(*i);
    }
    sum
}
RUST

expect() {
  local code=$1 log=$2 actual=0
  shift 2
  "$@" > "$log" 2>&1 || actual=$?
  cat "$log"
  if [[ $actual != "$code" ]]; then
    echo "$*: expected exit $code, got $actual" >&2
    exit 1
  fi
}

expect 6 direct.txt cargo verificable test src/lib.rs
cargo verificable init --test
registered=(cargo test --locked --offline --test verificable_tested -- --nocapture)
expect 0 registered.txt "${registered[@]}"
grep -Fq 'test result: ok. 1 passed' registered.txt
for log in direct.txt registered.txt; do
  grep -Fq 'tested total ' "$log"
  grep -Fq 'pbt passed inputs=1000 ' "$log"
done

# A real panic must reach catch_unwind and yield a reproducible failing input.
sed 's/let mut sum/assert!(!items.is_empty(), "empty slice"); let mut sum/' src/lib.rs > bad.rs
mv bad.rs src/lib.rs
expect 7 panic.txt cargo verificable test src/lib.rs
expect 101 registered-panic.txt "${registered[@]}"
grep -Fq 'test result: FAILED. 0 passed; 1 failed' registered-panic.txt
for log in panic.txt registered-panic.txt; do
  grep -Fxq '  failure function_panicked method=pbt' "$log"
  grep -Fxq '    items = []' "$log"
  grep -Fq '    message: empty slice' "$log"
done
