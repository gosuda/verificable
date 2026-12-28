#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=demo/check.sh
source "$here/../check.sh"
start_demo "$@"

# The contract still admits 4096. Only the implementation loses that input.
packet="$here/../../cases/packet.rs"
sed 's/length < 4097/length < 4096/' "$packet" > src/lib.rs
cat > tests/examples.rs <<'RS'
use subject::valid_length;

#[test]
fn empty() { assert!(!valid_length(0)); }
#[test]
fn minimum() { assert!(valid_length(1)); }
#[test]
fn payload() { assert!(valid_length(1500)); }
#[test]
fn below_limit() { assert!(valid_length(4095)); }
#[test]
fn oversized() { assert!(!valid_length(4097)); }
RS
cargo test --locked --test examples | tee examples.log
grep -Fq '5 passed' examples.log

cat > tests/regression.rs <<'RS'
#[test]
fn regression() {
    let accepted = subject::valid_length(4096);
    println!("valid_length(4096) expected true, got {accepted}");
    assert!(accepted);
}
RS
check_demo "$packet" valid_length 'valid_length(4096) expected true, got false'
