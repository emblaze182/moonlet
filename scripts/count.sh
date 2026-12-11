#!/usr/bin/env bash
# Instructions run, counted by valgrind's cachegrind (without its cache
# simulation): exact, and the same each time (see the seeds below), where a
# timing's noise (and the code layout's luck) is larger than a change's
# effect. Not callgrind: its call tracking misreads the dispatch loop, and
# its memory grows with the iterations of some loops until the system kills
# it. The last commit (built in /target/head by `./run count`) against the
# working tree, and C Lua, for each benchmark of tests/bench named, e.g.
# `./run count fib libcalls`.
#
# The string hash seeds are pinned, by a library loaded first that answers
# the two engines' sources of them: getrandom (moonlet's, through Rust's
# standard library) and time (C Lua's, which mixes in addresses that are
# the same in each run under valgrind). Left random, which keys collide
# changes from run to run, and with it the count, by up to a percent: more
# than many a change. Pinned, both builds of moonlet hash alike, and the
# difference is the change's own. No benchmark asks for the time.
set -u
pin=$(mktemp -d)
cat > "$pin/pin.c" <<'C'
#include <string.h>
#include <sys/types.h>
#include <time.h>
ssize_t getrandom(void *buf, size_t n, unsigned flags) { memset(buf, 0x5a, n); return (ssize_t)n; }
time_t time(time_t *t) { if (t) *t = 1; return 1; }
C
cc -shared -fPIC -O2 -o "$pin/pin.so" "$pin/pin.c" || exit 1
count() {
  LD_PRELOAD="$pin/pin.so" valgrind --tool=cachegrind --cache-sim=no --cachegrind-out-file=/dev/null "$@" 2>&1 >/dev/null \
    | awk '/I *refs/ { gsub(",", "", $4); print $4 }'
}
printf "%-18s %10s %10s %8s %10s %8s\n" bench "C Lua" head now change "now/C"
for b in "$@"; do
  f=tests/bench/$b.lua
  # The JSON benchmarks compare with lua-cjson, loaded under moonlet-json's names.
  ref=(lua5.4); case $b in json_*) ref=(lua5.4 -e "dofile'scripts/cjson-as-json.lua'") ;; esac
  c=$(count "${ref[@]}" "$f"); h=$(count /target/head/release/moonlet "$f"); n=$(count /target/release/moonlet "$f")
  awk -v b="$b" -v c="$c" -v h="$h" -v n="$n" 'BEGIN {
    printf "%-18s %9.1fM %9.1fM %7.1fM %+9.1f%% %7.2fx\n", b, c/1e6, h/1e6, n/1e6, (n-h)*100/h, n/c }'
done
