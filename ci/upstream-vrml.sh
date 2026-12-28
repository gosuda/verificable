#!/usr/bin/env bash
# A fresh, disposable hax package on GitHub-hosted Ubuntu x86_64.
set -euo pipefail
vermilion=7c83bbca96940538eb282a67ca923893e5aa0e06
aeneas=cfd79c8dfbf5c40cce1fb0bcf0cd0698ba648139
hax=4ab7afa35b8f0e0d7902d7c660875d93af4ad88e
smt=253c9233ae636fb2665b44f05f72909019eb8f7d

root="$RUNNER_TEMP/subject"
mkdir "$root" "$root/src"
cp lean/input.toml "$root/Cargo.toml"
cp lean/input.lock "$root/Cargo.lock"
cp cases/packet.rs "$root/src/lib.rs"
cd "$root"
cargo hax --version 2>&1 | tee version.log
grep -Fx 'commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39' version.log
cargo hax tools show
cargo hax into lean
cmp src/lib.rs "$GITHUB_WORKSPACE/cases/packet.rs"
cmp Cargo.lock "$GITHUB_WORKSPACE/lean/input.lock"
sha256sum src/lib.rs Cargo.lock
cd proofs/lean
cat Subject/Extraction.lean Subject/Extraction/{Funs,Specs}.lean
grep -F '(increment.pre x).holds' Subject/Extraction/Specs.lean
grep -F '(increment.post x res).holds' Subject/Extraction/Specs.lean
grep -F '(valid_length.post length res).holds' Subject/Extraction/Specs.lean
sha256sum Subject/Extraction.lean Subject/Extraction/{Funs,Specs}.lean

# Bring in the original Lean sources, independent of both the project's
# vendored subset and Vermilion's Lean 4.33 Lake configuration.
git init -q upstream
git -C upstream remote add origin https://github.com/ilyasergey/vermilion.git
git -C upstream sparse-checkout set lean
git -C upstream fetch --depth=1 --no-tags --filter=blob:none origin "$vermilion"
git -C upstream checkout -q --detach FETCH_HEAD
git -C upstream rev-parse HEAD HEAD:lean HEAD:lean/Vermilion/Obligations.lean
test "$(git -C upstream rev-parse HEAD)" = "$vermilion"
test "$(git -C upstream rev-parse HEAD:lean)" = a5b860315ebd74d7d1223c11a60b179f4b74ab99
git -C upstream diff --exit-code HEAD -- lean
grep -Fx 'import Smt' upstream/lean/Vermilion/Obligations.lean

# Resolve hax's release tags to commits. lean-smt pins compatible mathlib,
# auto and lean-cvc5 revisions in its own manifest.
sed -i "s/\"build-cfd79c8\"/\"$aeneas\"/;s/\"v0.3.46\"/\"$hax\"/" lakefile.toml
cat >> lakefile.toml <<EOF

[[require]]
name = "smt"
git = "https://github.com/ufmg-smite/lean-smt.git"
rev = "$smt"

[[lean_lib]]
name = "Vermilion"
srcDir = "upstream/lean"
EOF
cat lakefile.toml
grep -Fx leanprover/lean4:v4.36.0 lean-toolchain
lean --version | grep -F '611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9'
lake --keep-toolchain update
jq -r '.packages[] | [.name, .rev] | @tsv' lake-manifest.json
cd .lake/packages
test "$(git -C hax rev-parse HEAD)" = "$hax"
test "$(git -C aeneas rev-parse HEAD)" = "$aeneas"
test "$(git -C smt rev-parse HEAD)" = "$smt"
test "$(git -C mathlib rev-parse HEAD)" = fc4f59e577feb1a4956671bc04ac18aaaf8cd842
test "$(git -C cvc5 rev-parse HEAD)" = 8744fd2b77e226858177cd41de600b7ff6041fa9
test "$(git -C auto rev-parse HEAD)" = 1b07c5c089785e5811165f2c67d11ec3ffb3e58c

# Check the upstream native Lake releases before unpacking either plugin.
unpack_release() {
  local package=$1 repo=$2 tag=$3 digest=$4 archive="$1-x86_64-unknown-linux-gnu.tar.gz"
  curl -fsSL --retry 3 "https://github.com/$repo/releases/download/$tag/$archive" -o "$archive"
  echo "$digest  $archive" | sha256sum -c -
  mkdir -p "$package/.lake/build"
  tar xzf "$archive" -C "$package/.lake/build"
}
unpack_release cvc5 abdoo8080/lean-cvc5 8744fd2 d5f53cdd42ed2626fa92609ded62f48eeaae0a16f24e0c4bed53adf3a2778cfa
unpack_release auto leanprover-community/lean-auto v4.36.0 17557601b1fa7d3bca07195cc232342013b09c1dbf31b97cea9ccc4f12250cea
# lean-cvc5's Lake archive includes cvc5Enums.trace but omits the seven
# static link inputs outside .lake/build. Supply its exact Linux bundle.
curl -fsSL --retry 3 https://github.com/abdoo8080/cvc5/releases/download/cvc5-1.3.2/cvc5-Linux-x86_64-static.zip -o static.zip
echo 'c58214b797c1f276920e09d873977ecd6e7ec929b08a0c1efe5db0bd1e68fdb2  static.zip' | sha256sum -c -
unzip -q static.zip -d cvc5
ls cvc5/cvc5-Linux-x86_64-static/lib/*.a
cd ../..
# Keep the checked plugin for the proof even if Lake relinks its own copy.
cp .lake/packages/cvc5/.lake/build/lib/libcvc5_cvc5.so .
sha256sum libcvc5_cvc5.so > plugin.sha256
grep -rhE '^(public |meta |private )*import Mathlib(\.|$)' \
  .lake/packages/{aeneas/backends/lean/Aeneas*,hax/Hax,hax/CoreModels,smt/Smt} \
  upstream/lean/Vermilion | grep -oE 'Mathlib(\.[a-zA-Z0-9_]+)*' | sort -u > modules
mapfile -t modules < modules
lake --no-cache exe cache get "${modules[@]}"
lake --no-cache build Subject.Extraction Vermilion.Obligations
sha256sum -c plugin.sha256
