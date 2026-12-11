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
# Prints what loading $2 keeps and the peak, both in KB, run by $1.
load() {
  printf '%s\n' 'collectgarbage() collectgarbage() local a = collectgarbage("count")' \
    "local f = assert(loadfile(\"$2\"))" \
    'collectgarbage() collectgarbage() print(collectgarbage("count") - a) while f do end' > /tmp/load.lua
  "$1" /tmp/load.lua > /tmp/load.out & pid=$!
  read -r kept < /tmp/load.out
  echo "$kept $(awk '/VmHWM/ { print $2 }' "/proc/$pid/status")"
  kill "$pid"; wait "$pid" 2>/dev/null
}
k=0
for e in lua5.4 /target/head/release/moonlet /target/release/moonlet; do
  "$e" tests/mem/objects.lua > /tmp/mem.$k
  read -r _ empty < <(load "$e" /tmp/empty.lua)
  for s in 200 445; do
    read -r kept peak < <(load "$e" "/tmp/c$s.lua")
    printf 'compiling %s KB: kept\t%s\n' "$s" "$kept"
    printf 'compiling %s KB: real peak\t%s\n' "$s" "$((peak - empty))"
  done >> /tmp/mem.$k
  k=$((k + 1))
done
paste /tmp/mem.0 /tmp/mem.1 /tmp/mem.2 | awk -F '\t' 'BEGIN { printf "%-34s %10s %10s %10s %9s %7s\n", "case (KB)", "C Lua", "head", "now", "now/head", "now/C" }
    { printf "%-34s %10.1f %10.1f %10.1f %9.3f %7.2f\n", $1, $2, $4, $6, $6 / $4, $6 / $2 }'
