#!/usr/bin/env bash
# Allocations and bytes allocated per round, counted by valgrind's memcheck
# totals: C Lua, the last commit (built in /target/head by `./run churn`)
# and the working tree, for each operation of tests/mem/ops.txt
# (name|rounds|body, run as `local N = rounds body`). The first row,
# `start`, is the empty script's own totals: what starting a state costs.
# Every other row is counted above it, divided by its rounds.
set -u
count() {
  valgrind --tool=memcheck --leak-check=no "$@" 2>&1 >/dev/null \
    | awk '/total heap usage/ { gsub(",", ""); print $5, $9 }'
}
printf "%-10s %11s %11s %11s %11s %11s %11s\n" op "C allocs" "C bytes" "head allocs" "head bytes" "now allocs" "now bytes"
while IFS='|' read -r name rounds body; do
  printf 'local N = %s %s\n' "$rounds" "$body" > /tmp/op.lua
  echo "$name $rounds $(count lua5.4 /tmp/op.lua) $(count /target/head/release/moonlet /tmp/op.lua) $(count /target/release/moonlet /tmp/op.lua)"
done < tests/mem/ops.txt | awk '{
  for (i = 3; i <= 8; i++) if (NR == 1) base[i] = $i; else $i = ($i - base[i]) / $2
  printf "%-10s %11.1f %11.0f %11.1f %11.0f %11.1f %11.0f\n", $1, $3, $4, $5, $6, $7, $8 }'
