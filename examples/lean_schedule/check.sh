#!/usr/bin/env bash
# Run in a trusted checkout with Lean 4.36.0, Rust >= 1.89 and GNU timeout.
# This checks model proofs, the scheduler and their agreement, not extraction.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD
demo=$root/examples/lean_schedule
mkdir -p .work
tmp=$(mktemp -d "$root/.work/lean-schedule.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT

(
  cd "$demo"
  timeout 30 lean --githash | grep -Fx '611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9'
  timeout 120 lake --rehash build --wfail
  timeout 60 lake --wfail test
  timeout 60 lake env lean -DwarningAsError=true Checks.lean > "$tmp/axioms"
  for theorem in sharedStep conservation noDoubleApproval casApproves mutexApproves \
      doubleApproval retryThenDecline retryThenApprove; do
    grep -Fx "'Refund.$theorem' depends on axioms: [propext, Classical.choice, Quot.sound]" "$tmp/axioms"
  done
  for module in Schedule Refund Proofs Main; do
    timeout 120 lake env leanchecker -v "$module" | grep -Fx "replaying $module"
  done
)

timeout 600 cargo test --locked --lib testing::schedule -- --include-ignored
timeout 600 cargo test --locked --example lean_schedule -- --include-ignored --test-threads=1
example=(cargo run --quiet --locked --example lean_schedule)
timeout 600 "${example[@]}"
timeout 120 "${example[@]}" -- record "$tmp/first.json" > "$tmp/record"
timeout 120 "${example[@]}" -- replay "$tmp/first.json"
max=18446744073709551615
timeout 120 "${example[@]}" -- split "$max" "$max" "$max" > "$tmp/wide"
grep -F '36893488147419103230' "$tmp/wide" | grep -F 'FAIL'
printf '[["split",%s,%s,%s],["cas",0,1,2]]\n' "$max" "$max" "$max" |
  timeout 120 "${example[@]}" -- batch > "$tmp/paths.json"
grep -Fq '36893488147419103230' "$tmp/paths.json"

# A stale CAS must change execution AND break the unchanged inductive proof.
# Work in a fresh package so neither the sources nor the real oleans change.
mkdir -p "$tmp/lean" "$tmp/examples/lean_schedule"
cp lean/Schedule.lean "$tmp/lean/"
cd "$tmp/examples/lean_schedule"
cp "$demo"/{lean-toolchain,lakefile.toml,lake-manifest.json,Main.lean,Proofs.lean} .
sed 's/else if read = balance then/else if balance ≤ read then/' "$demo/Refund.lean" > Refund.lean
timeout 120 lake build --wfail Main
timeout 30 lake env lean --run Main.lean cas 10000 7000 7000 \
  '[["A.load","B.load","A.cas","B.cas"]]' | grep -q 'true]]$'
status=0
timeout 120 lake build --wfail Proofs > "$tmp/rejected" 2>&1 || status=$?
test "$status" -eq 1
grep -E "^error: Proofs\.lean:[0-9]+:[0-9]+: \`grind\` failed" "$tmp/rejected"
grep -Fq "Tactic \`decide\` proved that the proposition" "$tmp/rejected"
echo 'Negative control passed. The stale CAS caused two approvals and broke the proof.'
