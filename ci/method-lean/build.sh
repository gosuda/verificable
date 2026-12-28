#!/usr/bin/env bash
set -euo pipefail
cd "$RUNNER_TEMP/subject/proofs/lean"
lean --version
test "$(lean --githash)" = 611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9
src="$GITHUB_WORKSPACE/lean"
cp -R "$src"/{Audit.lean,Vermilion,Diagnostics.lean,lake-manifest.json} .
cat >> lakefile.toml <<'TOML'

[[lean_lib]]
name = "Vermilion"

[[lean_lib]]
name = "Audit"
TOML
mapfile -t modules < "$src/mathlib-modules"
lake exe cache get "${modules[@]}"
lake build Subject.Extraction Vermilion.Obligations Audit
cmp lake-manifest.json "$src/lake-manifest.json"
sha256sum -c extraction.sha256
