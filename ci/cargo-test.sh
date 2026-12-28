#!/usr/bin/env bash
# Two independent downstream packages. No CLI hook or changes to global Cargo settings.
set -euo pipefail
root="$1"
mkdir "$root"
export RUSTUP_TOOLCHAIN=1.100.1

prepare() {
  cargo new --quiet --vcs none --edition 2024 --lib "$root/$1"
  cd "$root/$1"
  mkdir tests
  echo '#[test] fn existing() { assert_eq!(2 + 2, 4); }' > tests/existing.rs
  cp tests/existing.rs "$root/existing.rs"
  if [[ $REGISTRY == true ]]; then
    cargo add --dev 'verificable@=0.1.0'
  else
    cargo add --dev --path "$GITHUB_WORKSPACE/target/package/verificable-0.1.0"
  fi
  test ! -e tests/verificable.rs
  cargo tree -e normal > normal.txt
  if grep -q 'verificable v' normal.txt; then exit 1; fi
}

expect_failed_test() {
  local reason=$1
  local status=0
  cargo test > failure.txt 2>&1 || status=$?
  cat failure.txt
  test "$status" -eq 101
  grep -Fq 'Running tests/verificable.rs' failure.txt
  grep -Fq 'test result: FAILED.' failure.txt
  grep -Fq "$reason" failure.txt
  cmp tests/existing.rs "$root/existing.rs"
}

prepare ordinary
cp "$GITHUB_WORKSPACE/cases/plain.rs" src/lib.rs
cargo verificable init
cmp src/lib.rs "$GITHUB_WORKSPACE/cases/plain.rs"
cmp tests/existing.rs "$root/existing.rs"
cat tests/verificable.rs
cargo test 2>&1 | tee plain.txt
grep -Fq 'tests::ordinary_input ... ok' plain.txt
grep -Fq 'existing ... ok' plain.txt
grep -Fq 'Running tests/verificable.rs' plain.txt
grep -Fq 'test result: ok. 1 passed' plain.txt
sed -i 's/if x < 255 { x + 1 } else { x }/x + 1/' src/lib.rs
expect_failed_test 'OpenGoals'
grep -Fq 'tests::ordinary_input ... ok' failure.txt

prepare contracts
cp "$GITHUB_WORKSPACE/cases/packet.rs" .
cargo verificable init packet.rs
cmp packet.rs "$GITHUB_WORKSPACE/cases/packet.rs"
cmp tests/existing.rs "$root/existing.rs"
cat tests/verificable.rs
grep -Fq 'verify_contracts' tests/verificable.rs
cargo test --test verificable -- --nocapture 2>&1 | tee packet.txt
grep -Fq 'Contracts' packet.txt
grep -Fq 'subject.increment.spec.proof' packet.txt
grep -Fq 'subject.valid_length.spec.proof' packet.txt
grep -Fq 'replayed 2 theorem(s)' packet.txt
grep -Fq 'test result: ok. 1 passed' packet.txt
sed -i 's/length < 4097/length < 4096/' packet.rs
expect_failed_test 'OpenGoals'
sed '/^#\[hax_lib::/d' "$GITHUB_WORKSPACE/cases/packet.rs" > packet.rs
expect_failed_test 'explicit hax_lib::ensures contracts required'
df -h .
