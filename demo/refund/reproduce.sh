#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=demo/check.sh
source "$here/../check.sh"
start_demo "$@"
keep=$#

# With no directory argument, let Verificable choose a private proof workspace.
prove() {
    local dir=$1
    shift
    if (( keep )); then
        set -- --keep "$dir" "$@"
    fi
    cargo verificable test --prove "$@"
}

expect() {
    local expected=$1 log=$2 actual=0
    shift 2
    "$@" > "$log" 2>&1 || actual=$?
    if [[ $actual != "$expected" ]]; then
        cat "$log" >&2
        echo "Expected exit $expected, got $actual" >&2
        exit 1
    fi
}

# Round the unit price first. Leave the contracts and Rust scenarios untouched.
sed 's|^        paid \* returned / purchased$|        paid / purchased * returned|' \
    "$here/refund.rs" > broken.rs
diff -u "$here/refund.rs" broken.rs || test "$?" = 1

# A failing property stops a mixed run before Lean, so check each separately.
echo 'Checking the rounded unit price against the cumulative refund policy...'
expect 1 broken.log prove broken --function cumulative broken.rs
grep '^open_goals cumulative ' broken.log
cp broken.rs src/lib.rs
expect 101 regression.log cargo test --locked --lib tests::one_at_a_time -- --exact --nocapture
grep -F 'Returned [1, 1, 1], refunded [3333, 3333, 3333], total 9999 won' regression.log
expect 7 property.log cargo verificable test --function OrderLine::refund broken.rs
grep -Fq 'failure ensures_violated method=pbt' property.log
cat property.log

cp "$here/refund.rs" src/lib.rs
cargo test --locked --lib -- --nocapture --test-threads=1 | tee fixed-tests.log
grep -Fq '8 passed' fixed-tests.log
grep -Fq 'Returned [1, 1, 1], refunded [3333, 3333, 3334], total 10000 won' fixed-tests.log
echo 'Checking the restored code with property tests and Lean...'
expect 6 fixed.log prove fixed src/lib.rs
cat fixed.log
grep -q '^verified cumulative .*property=contracts requires=true' fixed.log
grep -q '^verified OrderLine::record_return .*property=contracts requires=false' fixed.log
grep -q '^tested OrderLine::refund .*property=contracts requires=false' fixed.log
grep -Fq 'pbt passed inputs=1000 filtered=0 exhaustive=false' fixed.log
if (( keep )); then
    grep -Fxq 'DIAGNOSTICS OPEN' broken/prove.log
    test ! -e broken/replay.log
    grep -Fxq 'replaying VerificableProof' fixed/proof/replay.log
fi
cmp "$here/refund.rs" src/lib.rs
echo 'Refund demo passed. The restored code refunded all 10000 won.'
