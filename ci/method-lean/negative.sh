#!/usr/bin/env bash
set -euo pipefail
good="$RUNNER_TEMP/subject"
src="$GITHUB_WORKSPACE/ci/method-lean"
for variant in balance id result; do
  case "$variant" in
    balance) change='s/self.balance = x;/self.balance = if x == 0 { 1 } else { x };/' ;;
    id) change='s/self.balance = x;/self.balance = x; self.id = x;/' ;;
    result) change='s/^        previous$/        x/' ;;
  esac
  root="$RUNNER_TEMP/$variant"
  mkdir -p "$root/src"
  cp "$good"/Cargo.{toml,lock} "$root/"
  sed "$change" "$src/methods.rs" > "$root/src/lib.rs"
  cd "$root"
  diff -u "$good/src/lib.rs" src/lib.rs || test "$?" = 1
  cargo hax into lean
  cmp Cargo.lock "$good/Cargo.lock"
  cd proofs/lean
  base="$good/proofs/lean"
  for file in Types Specs ProofObligations; do
    cmp "Subject/Extraction/$file.lean" "$base/Subject/Extraction/$file.lean"
  done
  diff -u "$base/Subject/Extraction/Funs.lean" Subject/Extraction/Funs.lean || test "$?" = 1
  cp "$base"/{lakefile.toml,lake-manifest.json,Diagnostics.lean,Audit.lean,VerificableProof.lean} .
  cp -R "$base/Vermilion" .
  mkdir -p .lake/build/{lib/lean,ir}
  for path in packages build/lib/lean/Vermilion build/ir/Vermilion; do
    ln -s "$base/.lake/$path" ".lake/$path"
  done
  lake build Subject.Extraction Vermilion.Obligations Audit
  status=0
  timeout 180 lake env lean --json -DwarningAsError=true VerificableProof.lean > messages.log || status=$?
  lean --run Diagnostics.lean messages.log | tee prove.log
  test "$status" = 1
  grep -Fxq 'DIAGNOSTICS OPEN' prove.log
  grep -Eq '^METHOD GOALS write [1-9][0-9]*$' prove.log
  cd "$root"
  mkdir tests
  cp "$src/witness.rs" tests/
  VARIANT="$variant" cargo test --locked --test witness -- --nocapture
done
