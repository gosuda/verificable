#!/usr/bin/env bash
# Independent downstream packages. No CLI hook or changes to global Cargo settings.
set -euo pipefail
root="$1"
mkdir "$root"
export RUSTUP_TOOLCHAIN=1.100.1
# shellcheck source=ci/official_cargo.sh
source "$GITHUB_WORKSPACE/ci/official_cargo.sh"

prepare() {
  cargo new --quiet --vcs none --edition 2024 --lib "$root/$1"
  cd "$root/$1"
  mkdir tests
  printf '#[test]\nfn existing() {\n    assert_eq!(2 + 2, 4);\n}\n' > tests/existing.rs
  cp tests/existing.rs "$root/existing.rs"
  if [[ $REGISTRY == true ]]; then
    cargo add --dev 'verificable@=0.6.0'
  else
    cargo add --dev --path "$GITHUB_WORKSPACE/target/package/verificable-0.6.0"
  fi
  test ! -e tests/verificable.rs
  cargo tree -e normal > normal.txt
  if grep -q 'verificable v' normal.txt; then exit 1; fi
}

listed() {
  cargo test --test verificable -- --list | tee listed.txt
  test "$(grep -Fxc 'verify_source: test' listed.txt)" = 1
}

expect_failed_test() {
  listed
  local reason=$1
  local status=0
  cargo test > failure.txt 2>&1 || status=$?
  cat failure.txt
  test "$status" -eq 101
  grep -Fq 'Running tests/verificable.rs' failure.txt
  grep -Fq 'test result: FAILED.' failure.txt
  grep -Fq 'verify_source ... FAILED' failure.txt
  grep -Fq "$reason" failure.txt
  cmp tests/existing.rs "$root/existing.rs"
}

prepare ordinary
cp "$GITHUB_WORKSPACE/cases/plain.rs" src/lib.rs
cargo verificable init
listed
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
# Neither the caller nor this project's Cargo settings can hide the overflow.
mkdir .cargo
printf '[profile.dev]\noverflow-checks = false\n[build]\nrustflags = ["-Coverflow-checks=off"]\n' > .cargo/config.toml
CARGO_PROFILE_DEV_OVERFLOW_CHECKS=false expect_failed_test 'OpenGoals'
status=0
cargo verificable --keep kept src/lib.rs > kept.txt 2>&1 || status=$?
cat kept.txt
test "$status" -eq 3
grep -Fq 'unexpected Rust workspace configuration' kept.txt
test ! -e kept/hax.log

prepare contracts
cp "$GITHUB_WORKSPACE/cases/packet.rs" .
cargo verificable init packet.rs
# Formatting a consumer must leave the generated registration recognizable.
cp tests/verificable.rs before-format.rs
cargo fmt
cmp before-format.rs tests/verificable.rs
cargo verificable update-reduced | grep -F 'No registration changes.'
cmp before-format.rs tests/verificable.rs
listed
cmp packet.rs "$GITHUB_WORKSPACE/cases/packet.rs"
cmp tests/existing.rs "$root/existing.rs"
cat tests/verificable.rs
grep -Fq 'verify_pinned_scope' tests/verificable.rs
grep -Fq 'Scope::File' tests/verificable.rs
grep -Fq 'let conditional: &[&str] = &["increment"];' tests/verificable.rs
cargo test --test verificable -- --nocapture 2>&1 | tee packet.txt
grep -Fq 'Contracts' packet.txt
grep -Fq 'subject.increment.spec.proof' packet.txt
grep -Fq 'subject.valid_length.spec.proof' packet.txt
python3 -I "$GITHUB_WORKSPACE/ci/repository.py" --theorems 2 packet.txt
grep -Fq 'test result: ok. 1 passed' packet.txt
sed -i 's/length < 4097/length < 4096/' packet.rs
expect_failed_test 'OpenGoals'
# A smaller input domain cannot make an existing registration green.
sed -i '/^#\[hax_lib::ensures(|accepted|/i #[hax_lib::requires(length != 4096)]' packet.rs
expect_failed_test 'valid_length: new precondition on an unconditional contract'
cp "$GITHUB_WORKSPACE/cases/packet.rs" packet.rs
echo 'const EXTRA: u8 = 1;' >> packet.rs
expect_failed_test 'registered scope file changed to partial'
sed '/^#\[hax_lib::/d' "$GITHUB_WORKSPACE/cases/packet.rs" > packet.rs
expect_failed_test 'registered contracts removed'

# The policy is unchanged for unsigned lengths. Require review even for
# equivalent contract text and only accept the edited registration on --apply.
sed 's/length >= 1/length > 0/' "$GITHUB_WORKSPACE/cases/packet.rs" > packet.rs
cp tests/verificable.rs registered.rs
cp packet.rs reviewed.rs
cp Cargo.toml before.toml
expect_failed_test 'warning: "packet.rs": valid_length: ensures changed'
cargo verificable update-reduced | tee preview.txt
grep -F 'valid_length ensures:' preview.txt
grep -F 'No files changed.' preview.txt
test -z "$(find tests -name 'verificable.rs.*.bak')"
cmp registered.rs tests/verificable.rs
cmp reviewed.rs packet.rs
cargo verificable update-reduced --apply
cmp registered.rs tests/verificable.rs.*.bak
if cmp -s registered.rs tests/verificable.rs; then exit 1; fi
cmp reviewed.rs packet.rs
cmp before.toml Cargo.toml
cmp tests/existing.rs "$root/existing.rs"
listed
cargo test --locked -- --nocapture 2>&1 | tee approved.txt
grep -F 'verify_source ... ok' approved.txt
python3 -I "$GITHUB_WORKSPACE/ci/repository.py" --theorems 2 approved.txt
df -h .

# A package that manages test targets manually still runs the pinned projection
# on every cargo test. Its existing target, source and dependency remain intact.
prepare selected
sed -i '/^\[package\]/a autotests = false' Cargo.toml
cat >> Cargo.toml <<'TOML'

[[test]]
name = "existing"
path = "tests/existing.rs"
TOML
cat > src/lib.rs <<'RUST'
pub const OTHER: u8 = 4;
pub fn pick(x: u8) -> u8 { if x < 255 { x + 1 } else { x } }
pub fn separate() -> u8 { OTHER }
RUST
cp src/lib.rs "$root/mixed.rs"
cargo verificable init --function pick
cargo verificable init --function pick
test "$(grep -Fxc 'name = "verificable"' Cargo.toml)" = 1
test "$(grep -Fxc 'path = "tests/verificable.rs"' Cargo.toml)" = 1
test "$(grep -Fxc '#[test]' tests/verificable.rs)" = 1
test "$(grep -Fc 'fn verify_source()' tests/verificable.rs)" = 1
listed
cmp "$root/mixed.rs" src/lib.rs
cargo test -- --nocapture 2>&1 | tee selected.txt
grep -Fq 'existing ... ok' selected.txt
grep -Fq 'subject.pick.spec.proof' selected.txt
python3 -I "$GITHUB_WORKSPACE/ci/repository.py" --theorems 1 selected.txt
sed -i 's/if x < 255 { x + 1 } else { x }/x + 1/' src/lib.rs
expect_failed_test 'OpenGoals'
sed -i 's/fn pick(/fn gone(/' src/lib.rs
expect_failed_test 'no supported target named pick'

# Existing generated 0.1.0 tests still compile and run their strict APIs.
prepare legacy
cp "$GITHUB_WORKSPACE/cases/packet.rs" packet.rs
cat > tests/verificable.rs <<'RUST'
extern crate verificable;
#[test]
fn verify_source() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packet.rs");
    let source = std::fs::read_to_string(path)?;
    let report = verificable::verify_contracts(&source)?;
    println!("replayed {} theorem(s)", report.theorems.len());
    Ok(())
}
RUST
listed
cargo test --test verificable -- --nocapture 2>&1 | tee legacy.txt
grep -Fq 'replayed 2 theorem(s)' legacy.txt
sed -i '/^#\[hax_lib::/d' packet.rs
expect_failed_test 'explicit hax_lib::ensures contracts required'

# A qualified registration cannot silently switch to another getter.
prepare getters
cp "$GITHUB_WORKSPACE/cases/reading.rs" src/lib.rs
cat >> src/lib.rs <<'RUST'
pub struct Meter { pub current: u32 }
impl Meter { pub fn get(&self) -> u32 { self.current } }
RUST
cp Cargo.toml before.toml
cargo verificable init --function Reading::get
cargo verificable init --function Reading::get
cmp Cargo.toml before.toml
listed
grep -Fq '("Reading::get", Mode::PanicFreedom)' tests/verificable.rs
cargo test -- --nocapture 2>&1 | tee getter.txt
python3 -I "$GITHUB_WORKSPACE/ci/repository.py" --theorems 1 getter.txt
grep -Fq 'goals=0 closed_by=hax_mvcgen' getter.txt
sed -i 's/Reading/Sensor/g' src/lib.rs
expect_failed_test 'no supported target named Reading::get'
