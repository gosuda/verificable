#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=ci/official_cargo.sh
source "$GITHUB_WORKSPACE/ci/official_cargo.sh"
python3 -B "$GITHUB_WORKSPACE/ci/test_results.py"
cd "$RUNNER_TEMP/consumer"
test "$(command -v cargo-verificable)" = "$RUNNER_TEMP/install/bin/cargo-verificable"
cargo verificable --version | grep -Fx 'verificable 0.7.0'
cargo verificable doctor | tee doctor.txt
grep -Fx 'Local prerequisites only. No proof was run.' doctor.txt
grep -F "Host $(rustc -vV | awk '/^host:/ {print $2}')." doctor.txt
grep -F 'Local checks passed' doctor.txt
cargo verificable --verbose --keep good packet.rs | tee verified.txt
grep -E '^verified subject\.increment\.spec\.proof goals=4 .* correspondence=proved closed_by=vrml mode=contracts$' verified.txt
grep -E '^verified subject\.valid_length\.spec\.proof goals=3 .* correspondence=proved closed_by=vrml mode=contracts$' verified.txt
grep -Fx 'replayed 2 theorem(s) vrml=grind,grind,grind,grind,grind,grind,grind' verified.txt
test "$(grep -c ' mode=contracts$' verified.txt)" -eq 2
test -s good/proofs/lean/llbc/subject.llbc
cat good/audit.log
grep -Fx 'VERIFICABLE RELATED subject.increment.pre' good/correspondence.log
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs good increment valid_length

# Use the README, skill and CLI-generated tests in the same consumer.
cargo run --locked | tee library.txt
grep -F 'subject.increment.spec.proof: 4 goals' library.txt
grep -F 'subject.valid_length.spec.proof: 3 goals' library.txt
cargo verificable init packet.rs
cp tests/verificable.rs registered.rs
cargo verificable update-reduced
cmp registered.rs tests/verificable.rs
cargo test --locked --test verificable -- --list | tee listed.txt
test "$(grep -Fxc 'verify_source: test' listed.txt)" = 1
cargo test --locked -- --nocapture 2>&1 | tee registered.txt
grep -F 'test replay_duplicate_debit ... ok' registered.txt
grep -F 'delivery::__verificable_dst' registered.txt
grep -F 'withdraw::__verificable_dst' registered.txt
grep -F 'verify_source ... ok' registered.txt
python3 -I "$GITHUB_WORKSPACE/ci/repository.py" --theorems 2 registered.txt
python3 -B "$GITHUB_WORKSPACE/ci/tokio_consumer.py"

# Change only the implementation. Neither a tool error nor a timeout counts.
sed 's/length < 4097/length < 4096/' packet.rs > bad.rs
status=0
cargo verificable --verbose --keep bad bad.rs || status=$?
test "$status" -eq 1
grep -Fx 'DIAGNOSTICS OPEN' bad/prove.log
grep -F 'length < 4096#u32' bad/prove.log
python3 -B "$GITHUB_WORKSPACE/ci/results.py" open bad
cmp good/proofs/lean/Subject/Extraction/Specs.lean bad/proofs/lean/Subject/Extraction/Specs.lean
mv bad.rs packet.rs
status=0
cargo test --locked > failure.txt 2>&1 || status=$?
cat failure.txt
test "$status" -eq 101
grep -F 'verify_source ... FAILED' failure.txt
grep -Fq 'OpenGoals' failure.txt
