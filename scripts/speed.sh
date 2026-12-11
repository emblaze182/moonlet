#!/usr/bin/env bash
# Times each benchmark in tests/bench with C Lua 5.4.7 and with moonlet
# (the json_ ones with lua-cjson and with moonlet-json),
# best of three runs, and checks that both print the same.
set -uo pipefail
MOONLET=${MOONLET:-/target/release/moonlet}
best() {
  local b=999999999
  for _ in 1 2 3; do
    local s e
    s=$(date +%s%N); "$@" >/dev/null 2>&1; e=$(date +%s%N)
    local t=$(( (e - s) / 1000000 ))
    (( t < b )) && b=$t
  done
  echo "$b"
}
printf "%-10s %10s %10s %8s\n" bench "C Lua ms" "moonlet ms" ratio
for f in tests/bench/*.lua; do
  name=$(basename "$f" .lua)
  # The JSON benchmarks compare with lua-cjson, loaded under moonlet-json's names.
  ref=(lua5.4); case $name in json_*) ref=(lua5.4 -e "dofile'scripts/cjson-as-json.lua'") ;; esac
  if [ "$("${ref[@]}" "$f" 2>&1)" != "$("$MOONLET" "$f" 2>&1)" ]; then
    echo "$name: OUTPUT DIFFERS"; continue
  fi
  c=$(best "${ref[@]}" "$f"); m=$(best "$MOONLET" "$f")
  printf "%-10s %10d %10d %7.2fx\n" "$name" "$c" "$m" "$(awk "BEGIN { print $m / ($c > 0 ? $c : 1) }")"
done
