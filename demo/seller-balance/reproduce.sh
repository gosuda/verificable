#!/usr/bin/env bash
# Run the proof and both negative controls, or just --rust or --bench.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=demo/check.sh
source "$here/../check.sh"
mode=check
case ${1-} in
    --rust|--bench) mode=$1; shift ;;
esac
start_demo "$@"

# Compile the same policy bytes we hand to Lean. Keep one self-contained
# file so Verificable can follow each wrapper's call in the PBT harness.
assemble() {
    cat "$1" "$here/balance.rs" > src/lib.rs
}
assemble "$here/policy.rs"
if [[ $mode == --bench ]]; then
    cp "$here/bench.rs" src/main.rs
    rustc -Vv
    cargo run --release --locked
    exit
fi
cp "$here/races.rs" tests/races.rs
if [[ $mode == --rust ]]; then
    cargo test --locked --test races -- --show-output
    exit
fi

# Use this checkout's CLI, even if a different version is installed.
cargo build --locked --manifest-path "$here/../../Cargo.toml" --bin cargo-verificable
cli="$CARGO_TARGET_DIR/debug/cargo-verificable"
"$cli" --version
expect_exit() {
    local expected=$1 code=0
    shift
    "$@" || code=$?
    if [[ $code != "$expected" ]]; then
        echo "Expected exit $expected, got $code for $*" >&2
        exit 1
    fi
}

echo "Break only the full refund guard"
sed 's/^        if balance >= amount {$/        if balance > amount {/' "$here/policy.rs" > broken.rs
diff -u "$here/policy.rs" broken.rs || test "$?" = 1
expect_exit 1 "$cli" --json broken.rs | tee broken.json
grep -Fq '"status":"open_goals"' broken.json
assemble broken.rs
expect_exit 101 cargo test --locked --test races full_refund -- --exact 2>&1 | tee broken.log
grep -Fq 'got Mutex (false, 10000), CAS (false, 10000)' broken.log
cp src/lib.rs broken-calls.rs
for target in locked cas; do
    expect_exit 7 "$cli" test --prove --function "$target" broken-calls.rs | tee "$target.log"
    grep -Fq 'failure ensures_violated' "$target.log"
done

echo "Restore the policy and check the proof, single calls and real threads"
assemble "$here/policy.rs"
"$cli" "$here/policy.rs" | tee proof.log
grep -Fq 'verified subject.next_balance.spec.proof ' proof.log
grep -Fq 'mode=contracts' proof.log
grep -Fq 'replayed 1 theorem(s)' proof.log
for target in locked cas; do
    expect_exit 6 "$cli" test --prove --function "$target" src/lib.rs
done
expect_exit 2 "$cli" test --prove --function race tests/races.rs | tee thread.log
grep -Fq 'unsupported race ' thread.log
cargo test --locked --test races -- --show-output
