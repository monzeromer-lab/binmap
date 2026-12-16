#!/usr/bin/env bash
# Capture a core dump of one of the bugs that ends in a signal, for opening in
# the application. Not needed by `binmap-eval acceptance4`, which runs each bug
# itself. See ../crasher/capture.sh for why this goes through gdb.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p cores
cargo build --release
for bug in broken_list cleared_pointer tagged_pointer; do
  gdb -nx --batch -ex run -ex "generate-core-file cores/$bug.core" \
      --args ./target/release/culprit "$bug" >/dev/null 2>&1 || true
done
ls -la cores/
