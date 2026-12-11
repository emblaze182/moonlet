#!/usr/bin/env bash
# Memory, in KB: C Lua, the last commit (built in /target/head by
# `./run mem`) and the working tree.
# - Live memory per kind of object (tests/mem/objects.lua).
# - Compiling the official suite's files, joined, each wrapped in a
#   function: what the compiled script keeps (collectgarbage("count")
#   before and after loadfile, the function held), and the process's real
#   peak (VmHWM) at that moment, above an empty script's. The script cannot
#   read /proc itself (moonlet's CLI has no io.open), so it prints what it
#   kept and spins, holding the function, while the shell reads its VmHWM.
# - 100,000 coroutines, each waiting in a yield, the same way: what they
#   keep, and the real peak while they are made (a coroutine's stack is
#   given back only by a collection, so the peak shows how far the process
#   grows before that, and whether the memory given back is used again).
set -u
# The joined scripts: each file in name order, a first line starting with
# '#' dropped, as `local function fN(...)\n<file>\nend\n`; c200 stops once
# 200,000 bytes are passed, c445 takes them all.
: > /tmp/c445.lua; : > /tmp/empty.lua; rm -f /tmp/c200.lua /tmp/load.out; mkfifo /tmp/load.out; i=0
for f in /opt/lua-tests/*.lua; do
  i=$((i + 1))
  { echo "local function f$i(...)"; sed '1{/^#/d}' "$f"; printf '\nend\n'; } >> /tmp/c445.lua
  [ -e /tmp/c200.lua ] || [ "$(wc -c < /tmp/c445.lua)" -le 200000 ] || cp /tmp/c445.lua /tmp/c200.lua
done
# Runs script $2 with $1, which prints what it keeps and spins holding it;
# prints that and the process's peak, both in KB.
held() {
  "$1" "$2" > /tmp/load.out & pid=$!
  read -r kept < /tmp/load.out
  echo "$kept $(awk '/VmHWM/ { print $2 }' "/proc/$pid/status")"
  kill "$pid"; wait "$pid" 2>/dev/null
}
# Prints what loading $2 keeps and the peak, run by $1.
load() {
  printf '%s\n' 'collectgarbage() collectgarbage() local a = collectgarbage("count")' \
    "local f = assert(loadfile(\"$2\"))" \
    'collectgarbage() collectgarbage() print(collectgarbage("count") - a) while f do end' > /tmp/load.lua
  held "$1" /tmp/load.lua
}
printf '%s\n' 'collectgarbage() collectgarbage() local a = collectgarbage("count")' \
  'local t = {} for i = 1, 1e5 do t[i] = coroutine.create(function() coroutine.yield() end) coroutine.resume(t[i]) end' \
  'collectgarbage() collectgarbage() print(collectgarbage("count") - a) while t do end' > /tmp/co.lua
k=0
for e in lua5.4 /target/head/release/moonlet /target/release/moonlet; do
  "$e" tests/mem/objects.lua > /tmp/mem.$k
  read -r _ empty < <(load "$e" /tmp/empty.lua)
  for s in 200 445; do
    read -r kept peak < <(load "$e" "/tmp/c$s.lua")
    printf 'compiling %s KB: kept\t%s\n' "$s" "$kept"
    printf 'compiling %s KB: real peak\t%s\n' "$s" "$((peak - empty))"
  done >> /tmp/mem.$k
  read -r kept peak < <(held "$e" /tmp/co.lua)
  printf '100,000 coroutines: kept\t%s\n' "$kept" >> /tmp/mem.$k
  printf '100,000 coroutines: real peak\t%s\n' "$((peak - empty))" >> /tmp/mem.$k
  k=$((k + 1))
done
paste /tmp/mem.0 /tmp/mem.1 /tmp/mem.2 | awk -F '\t' 'BEGIN { printf "%-34s %10s %10s %10s %9s %7s\n", "case (KB)", "C Lua", "head", "now", "now/head", "now/C" }
    { printf "%-34s %10.1f %10.1f %10.1f %9.3f %7.2f\n", $1, $2, $4, $6, $6 / $4, $6 / $2 }'
