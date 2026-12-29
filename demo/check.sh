#!/usr/bin/env bash
# Shared by the grid, packet, refund and seller balance demos. All edits happen in a fresh package.
set -euo pipefail

start_demo() {
    local root
    root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
    if (( $# == 0 )); then
        work=$(mktemp -d)
        [[ $work == /* ]] || work="$PWD/$work"
        trap 'rm -rf -- "$work"' EXIT
    elif (( $# == 1 )); then
        work=$1
        mkdir -- "$work"
    else
        echo "usage: bash $0 [NEW_DIR]" >&2
        exit 2
    fi
    cp "$root/lean/input.toml" "$work/Cargo.toml"
    cp "$root/lean/input.lock" "$work/Cargo.lock"
    cd -- "$work"
    mkdir src tests
    # Both packages are named subject. Keep their Cargo artifacts separate.
    export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_BUILD_DIR="$PWD/target"
}

check_demo() {
    local original=$1 target=$2 mismatch=$3 proof=0 regression=0
    diff -u "$original" src/lib.rs || test "$?" = 1
    cargo verificable --function "$target" --keep broken src/lib.rs || proof=$?
    test "$proof" = 1
    grep -Fxq 'DIAGNOSTICS OPEN' broken/prove.log
    test ! -e broken/replay.log

    # An open goal alone does not establish a bug. Check a concrete input.
    cargo test --locked --test regression -- --nocapture 2>&1 | tee regression.log || regression=$?
    test "$regression" = 101
    grep -Fq "$mismatch" regression.log

    cp "$original" src/lib.rs
    cargo test --locked --test '*' -- --show-output | tee fixed-tests.log
    grep -Fxq 'test regression ... ok' fixed-tests.log
    cargo verificable --function "$target" --keep fixed src/lib.rs | tee fixed.log
    grep -Fq "verified subject.$target.spec.proof " fixed.log
    grep -Fq 'replayed 1 theorem(s)' fixed.log
    grep -Fxq 'replaying VerificableProof' fixed/replay.log
    for file in Specs ProofObligations; do
        cmp "broken/proofs/lean/Subject/Extraction/$file.lean" \
            "fixed/proofs/lean/Subject/Extraction/$file.lean"
    done
    cmp "$original" src/lib.rs
}
