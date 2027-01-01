#!/usr/bin/env bash
# All selected methods run through the installed CLI, the generated hax
# obligations and kernel replay. An independent native run checks each edit.
set -euo pipefail
root="$1"
mkdir -p "$root/src"
cp cases/reading.rs "$root/src/lib.rs"
cp cases/account.rs "$root/account.rs"
cd "$root"
cargo verificable src/lib.rs | tee reading.txt
grep -F 'target Reading::get ' reading.txt
grep -E '^verified subject\..+ goals=0 .*closed_by=hax_mvcgen mode=panic-freedom$' reading.txt
grep -Ex '(replayed|replay evidence for) 1 theorem\(s\) vrml=unused' reading.txt
cmp src/lib.rs "$GITHUB_WORKSPACE/cases/reading.rs"

# Two owners with a get method and a receiver-free associated function.
cp src/lib.rs owners.rs
cat >> owners.rs <<'RUST'
pub struct Meter { pub current: u32 }
impl Meter {
    pub fn get(&self) -> u32 { self.current }
    pub fn smaller(x: u32, y: u32) -> u32 { if x < y { x } else { y } }
}
RUST
cargo verificable --keep owners owners.rs | tee owners.txt
grep '^replayed 3 theorem(s)' owners.txt
for method in Reading.get Meter.get Meter.smaller; do
  test "$(grep '^VERIFICABLE METHOD ' owners/audit.log | grep -Fc " subject.$method")" = 1
done
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs owners Reading::get Meter::get Meter::smaller

# rustc derives PartialEq for an enum with intrinsics of its own. The second is
# only needed when every variant has fields. The getters must stay verified.
cat > enums.rs <<'RUST'
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Kind { Fixed, Timed }
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Entry { pub n: u32, pub kind: Kind }
impl Entry { pub fn size(&self) -> u32 { self.n } }
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Limit { Bounded(u32), Span { from: u64, open: bool } }
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Lease { pub floor: u64, pub limit: Limit }
impl Lease { pub fn bottom(&self) -> u64 { self.floor } }
RUST
cargo verificable --keep enums enums.rs | tee enums.txt
grep '^replayed 2 theorem(s)' enums.txt
for method in Entry.size Lease.bottom; do
  test "$(grep '^VERIFICABLE METHOD ' enums/audit.log | grep -Fc " subject.$method")" = 1
done
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs enums Entry::size Lease::bottom
# Confirm that the extraction contains both derived comparisons.
for name in discriminant_value unreachable; do
  grep -Fq "\"$name\"" enums/proofs/lean/llbc/subject.llbc
done

sed 's/self.balance < 100/self.balance > 0xffff_ffff/' account.rs > impossible.rs
code=0
cargo verificable --function Account::increment --keep impossible impossible.rs 2> reason.txt || code=$?
test "$code" = 2
grep -F 'Account::increment: precondition=impossible' reason.txt
test ! -d impossible
cargo verificable --keep account account.rs 2>diagnostics.txt | tee account.txt
grep -F 'Account::increment precondition=witness verificable_field0=0 verificable_field1=0' diagnostics.txt
grep '^replayed 3 theorem(s)' account.txt
for method in Account.impl.balance Account.set Account.increment; do
  test "$(grep '^VERIFICABLE METHOD ' account/audit.log | grep -Fc " subject.$method")" = 1
done
test "$(grep -c '^VERIFICABLE CHECKED ' account/audit.log)" = 3
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs account Account::balance Account::set Account::increment
cat account/proofs/lean/Subject/Extraction/{Funs,Specs}.lean
cat account/{prove,audit,replay}.log
cmp account.rs "$GITHUB_WORKSPACE/cases/account.rs"

sed 's/self.balance = x;/self.balance = old;/' account.rs > stored.rs
sed 's/self.balance = x;/self.balance = x; self.id = x;/' account.rs > preserved.rs
sed 's/^        old$/        x/' account.rs > returned.rs
for trial in stored preserved returned; do
  code=0
  cargo verificable --function Account::set --keep "$trial" "$trial.rs" || code=$?
  test "$code" = 1
  grep -Fx 'DIAGNOSTICS OPEN' "$trial/prove.log"
  python3 -B "$GITHUB_WORKSPACE/ci/results.py" open "$trial"
  if cmp -s "$trial.rs" account.rs; then exit 1; fi
done

# These definitions are the original Rust inputs, not the verifier's wrappers.
mkdir -p witness/src
cp "$GITHUB_WORKSPACE/lean/input.toml" witness/Cargo.toml
cp "$GITHUB_WORKSPACE/lean/input.lock" witness/Cargo.lock
cp account.rs stored.rs preserved.rs returned.rs witness/src/
cat > witness/src/main.rs <<'RUST'
mod account;
mod stored;
mod preserved;
mod returned;
fn main() {
    let mut good = account::Account { balance: 3, id: 9 };
    assert_eq!(good.balance(), 3);
    assert_eq!(good.set(7), 3);
    assert_eq!((good.balance, good.id), (7, 9));
    good.increment();
    assert_eq!((good.balance, good.id), (8, 9));

    let mut wrong = stored::Account { balance: 3, id: 9 };
    assert_eq!(wrong.set(7), 3);
    assert_eq!(wrong.balance, 3);
    let mut altered = preserved::Account { balance: 3, id: 9 };
    assert_eq!(altered.set(7), 3);
    assert_eq!(altered.id, 7);
    let mut result = returned::Account { balance: 3, id: 9 };
    assert_eq!(result.set(7), 7);
    println!("set(7) on (3,9): observed stored=3 instead of 7, id=7 instead of 9, returned=7 instead of 3 in separate mutants");
}
RUST
cargo +1.100.1 run --locked --manifest-path witness/Cargo.toml
