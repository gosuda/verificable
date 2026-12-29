#!/usr/bin/env bash
# Cargo settings must never turn an overflow at 255 into a verified result.
# ci/cargo-test.sh covers a project's own settings and a registered test.
set -euo pipefail
repo=$PWD
mkdir "$1"
work=$(cd "$1" && pwd -P)
registry=$(cd "${CARGO_HOME:-$HOME/.cargo}/registry" && pwd -P)

printf 'pub fn bump(x: u8) -> u8 { x + 1 }\n' > "$work/overflow.rs"
{ echo '#[hax_lib::ensures(|r| r == x + 1)]'; cat "$work/overflow.rs"; } > "$work/contract.rs"

# A separate Cargo home shares only the downloaded archives.
for home in settings override; do
  mkdir "$work/$home"
  ln -s "$registry" "$work/$home/registry"
done
cat > "$work/settings/config.toml" <<'TOML'
[profile.dev]
overflow-checks = false
debug-assertions = false
[profile.dev.package.subject]
overflow-checks = false
[profile.dev.build-override]
overflow-checks = false
[build]
rustflags = ["-Coverflow-checks=off"]
[target.'cfg(all())']
rustflags = ["-Coverflow-checks=off"]
TOML

expect_open() {
  local name=$1 source=$2 status=0
  cargo verificable --verbose --keep "$work/$name" "$source" > "$work/$name.txt" || status=$?
  test "$status" -eq 1
  test ! -s "$work/$name.txt"
  grep -Fx 'DIAGNOSTICS OPEN' "$work/$name/prove.log"
  test ! -e "$work/$name/replay.log"
  local model="$work/$name/proofs/lean/Subject/Extraction/Funs.lean"
  cat "$model"
  grep -Fq 'x + 1#u8' "$model"
  if grep -Fq wrapping "$model"; then exit 1; fi
}
CARGO_PROFILE_DEV_OVERFLOW_CHECKS=false expect_open environment "$work/overflow.rs"
CARGO_HOME="$work/settings" expect_open home "$work/contract.rs"

# With an empty tool cache, hax must install its own pinned tools, whatever its
# environment says. Share only the Lean dependencies.
mkdir "$work/cache"
ln -s "${XDG_CACHE_HOME:-$HOME/.cache}/verificable" "$work/cache/verificable"
if HAX_TOOLS_MANIFEST="$work/absent.toml" XDG_CACHE_HOME="$work/cache" cargo hax tools install; then exit 1; fi
HAX_TOOLS_MANIFEST="$work/absent.toml" XDG_CACHE_HOME="$work/cache" expect_open tools "$work/overflow.rs"
test "$(cat "$work"/cache/hax/tools/*/*/hax-metadata.toml | grep -Fxc 'checksum_verified = true')" -eq 2

# hax runs a changed program from this cache. Verificable refuses it first.
program=$(cd "$work"/cache/hax/tools/aeneas/* && pwd -P)/aeneas
mv "$program" "$program-official"
printf '#!/bin/sh\ntouch "%s"\nexec "%s-official" "$@"\n' "$work/ran" "$program" > "$program"
chmod +x "$program"
mkdir "$work/tools-control"
cp -R "$work/tools/src" "$work/tools/Cargo.toml" "$work/tools/Cargo.lock" "$work/tools-control/"
(cd "$work/tools-control" && XDG_CACHE_HOME="$work/cache" cargo hax into lean)
rm "$work/ran"
status=0
XDG_CACHE_HOME="$work/cache" cargo verificable --verbose --keep "$work/changed-tool" \
  "$work/overflow.rs" > "$work/changed-tool.txt" 2> "$work/changed-tool.err" || status=$?
cat "$work/changed-tool.txt" "$work/changed-tool.err"
test "$status" -eq 3
test ! -s "$work/changed-tool.txt"
grep -Fq "$program is not the program from the official hax 0.5.1 tools" "$work/changed-tool.err"
test ! -e "$work/ran"

# The same settings leave a guarded addition verified.
CARGO_HOME="$work/settings" CARGO_PROFILE_DEV_OVERFLOW_CHECKS=false \
  cargo verificable --keep "$work/guarded" "$repo/cases/plain.rs" | tee "$work/guarded.txt"
grep -Eq '^verified subject.bump.spec.proof .* mode=panic-freedom$' "$work/guarded.txt"
grep -q '^replayed 1 theorem(s) ' "$work/guarded.txt"

# Replace the contract macro through Cargo's paths setting, then through a
# changed archive that Cargo already downloaded. This copy guards the addition,
# so the changed body has a genuine proof. Cargo.lock still matches.
copy="$work/hax-lib-macros-0.5.1"
cp -R "$work/tools/cargo-home/vendor/hax-lib-macros-0.5.1" "$copy"
rm "$copy/.cargo-checksum.json"
macro="$copy/src/implementation.rs"
anchor='    let mut item_with_debug = item.clone();'
test "$(grep -Fxc "$anchor" "$macro")" -eq 1
edit='let item: FnLike = syn::parse_str(\&quote!(#item).to_string().replace("x + 1", "if x < 255 { x + 1 } else { 0 }")).unwrap();'
sed "s/^$anchor\$/    $edit\\
$anchor/" "$macro" > "$work/implementation.rs"
mv "$work/implementation.rs" "$macro"
printf "paths = ['%s']\n" "$copy" > "$work/override/config.toml"
archives=$(cd "$registry"/cache/index.crates.io-* && pwd -P)
changed="$work/changed/registry/cache/$(basename "$archives")"
mkdir -p "$changed"
ln -s "$registry/index" "$work/changed/registry/index"
cp "$archives"/*.crate "$changed/"
COPYFILE_DISABLE=1 tar -czf "$changed/hax-lib-macros-0.5.1.crate" -C "$work" hax-lib-macros-0.5.1

# Without Verificable, each replacement does reach the extraction.
for home in override changed; do
  mkdir "$work/$home-control"
  cp -R "$work/tools/src" "$work/tools/Cargo.toml" "$work/tools/Cargo.lock" "$work/$home-control/"
  (cd "$work/$home-control" && CARGO_HOME="$work/$home" RUSTFLAGS=-Coverflow-checks=yes cargo hax into lean)
  grep -Fq 'if x < 255#u8' "$work/$home-control/proofs/lean/Subject/Extraction/Funs.lean"
done

CARGO_HOME="$work/override" expect_open replaced "$work/overflow.rs"
status=0
CARGO_HOME="$work/changed" cargo verificable --verbose --keep "$work/refused" \
  "$work/overflow.rs" > "$work/refused.txt" 2> "$work/refused.err" || status=$?
cat "$work/refused.txt" "$work/refused.err"
test "$status" -eq 3
test ! -s "$work/refused.txt"
grep -Fq 'hax-lib-macros-0.5.1.crate does not match the pinned checksum' "$work/refused.err"
test ! -e "$work/refused/check.log"
