# shellcheck shell=bash
# Source this before a step installs the published crate or builds a project
# that depends on it. Users run the Cargo that ships with Rust, so registry=true
# takes the fork off PATH and fails unless the official Cargo runs instead.
# With registry=false this changes nothing.
if [[ $REGISTRY == true ]]; then
  # Bash 3.2 on macOS needs the pattern in a variable because it has slashes.
  fork="$RUNNER_TEMP/cargo-fork:"
  export PATH="${PATH//"$fork"/}" RUSTUP_TOOLCHAIN=1.100.1
  official=$(cargo --version)
  echo "Published crate checks run $(command -v cargo): $official"
  if [[ $official != 'cargo 1.100.1 (3acc79c0c 2026-11-05)' ]]; then
    echo 'Expected the official Cargo 1.100.1' >&2
    exit 1
  fi
fi
