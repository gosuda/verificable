#!/usr/bin/env bash
# Reproduce both vendor patches, in order, against the pinned source.
set -euo pipefail
rev=7c83bbca96940538eb282a67ca923893e5aa0e06
scratch=$(mktemp -d)
trap 'rm -r "$scratch"' EXIT
curl -fsSL --retry 3 "https://codeload.github.com/ilyasergey/vermilion/tar.gz/$rev" |
  tar xz --strip-components=1 -C "$scratch" "vermilion-$rev/lean/Vermilion" "vermilion-$rev/LICENSE"
patch -s -d "$scratch" -p1 < ci/without-smt.patch
patch -s -d "$scratch" -p1 < ci/heuristics.patch
cmp LICENSE "$scratch/LICENSE"
count=0
for path in lean/Vermilion/*.lean lean/Vermilion/Vstd/*.lean; do
  cmp "$path" "$scratch/$path"
  count=$((count + 1))
done
test "$count" -eq 12
echo "Reproduced $count Lean modules from Vermilion $rev with the SMT exclusion and tactic ordering patches"
