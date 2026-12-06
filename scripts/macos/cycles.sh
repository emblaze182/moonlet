#!/usr/bin/env bash
# Cycles and instructions of the working tree and of C Lua 5.4.7, both built
# natively on the Mac, read from the CPU's counters by Xcode's Instruments:
# `scripts/macos/cycles.sh fib libcalls` (benchmarks of tests/bench).
#
# On a Mac, Docker's Linux VM hides the counters, so these
# measurement builds, and only these, run on the host: offline (moonlet has
# no dependencies), into a directory outside the project. Needs Xcode and
# the Rust of the Docker image (1.100) in ~/.cargo/bin.
set -eu
cd "$(dirname "$0")/../.."
out=${MOONLET_HOST_DIR:-${TMPDIR:-/tmp}/moonlet-host}
mkdir -p "$out"
PATH="$HOME/.cargo/bin:$PATH" cargo build --release --locked --offline -q -p moonlet-cli --target-dir "$out/target"
# C Lua from the source the Docker image uses, checked the same way.
if [ ! -x "$out/lua/src/lua" ]; then
  curl -sSfL -o "$out/lua.tar.gz" https://www.lua.org/ftp/lua-5.4.7.tar.gz
  echo "9fbf5e28ef86c69858f6d3d34eccc32e911c1a28b4120ff3e84aaa70cfbf1e30  $out/lua.tar.gz" | shasum -a 256 -c - >/dev/null
  mkdir -p "$out/lua" && tar -xzf "$out/lua.tar.gz" -C "$out/lua" --strip-components=1
  make -C "$out/lua" macosx >/dev/null
fi
scripts=()
for b in "$@"; do scripts+=("tests/bench/$b.lua"); done
DEVELOPER_DIR=${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer} python3 scripts/macos/counters.py \
  scripts/macos/cpu-counters.tracetemplate "C Lua=$out/lua/src/lua" "moonlet=$out/target/release/moonlet" -- "${scripts[@]}"
