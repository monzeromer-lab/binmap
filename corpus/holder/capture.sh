#!/usr/bin/env bash
# Capture the cores whose contents the crash tests know. As in
# corpus/crasher/capture.sh, under gdb and not committed.
set -euo pipefail
cd "$(dirname "$0")"
command -v gdb >/dev/null || { echo "gdb is required to capture cores" >&2; exit 1; }

# The environment wins over a machine's own cargo settings, which may leave
# variables out of a build.
export CARGO_PROFILE_DEV_DEBUG=2 CARGO_PROFILE_RELEASE_DEBUG=2
cargo build
cargo build --release

for build in debug release; do
  mkdir -p "cores/$build"
  cp "target/$build/holder" "cores/$build/holder"
  for how in values floats overflow literal formatted index expect silent number; do
    core="cores/$build/$how.core"
    rm -f "$core"
    gdb -nx --batch -ex run -ex "generate-core-file $core" \
        --args "./cores/$build/holder" "$how" >/dev/null 2>&1 || true
    [ -s "$core" ] || { echo "no core for $build $how" >&2; exit 1; }
  done
done
# Rust catches an overflow, says so, and aborts. That is the core a user has,
# and the one gdb stops at above is not.
for build in debug release; do
  core="cores/$build/overflow-caught.core"
  rm -f "$core"
  gdb -nx --batch -ex "handle SIGSEGV nostop noprint pass" -ex run \
      -ex "generate-core-file $core" \
      --args "./cores/$build/holder" overflow >/dev/null 2>&1 || true
  [ -s "$core" ] || { echo "no core for $build overflow-caught" >&2; exit 1; }
done
ls -la cores/*
