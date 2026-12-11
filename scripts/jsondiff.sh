#!/usr/bin/env bash
# Generated comparisons of moonlet-json with lua-cjson: each generator in
# tests/json/gen, run by lua5.4 with lua-cjson (scripts/cjson-as-json.lua)
# and by moonlet with moonlet-json, from the same seed; outputs compared
# byte for byte (through files: a shell variable would drop zero bytes).
# Run by `./run jsondiff [count] [seed]`; the count is per generator.
# Outputs that differ are kept in /target/fuzz/jsondiff-differ.
set -uo pipefail
MOONLET=${MOONLET:-/target/release/moonlet}
count=${1:-2000}
seed=${2:-$(date +%s)}
keep=/target/fuzz/jsondiff-differ
mkdir -p "$keep"
out=$(mktemp -d)
bad=0
for f in tests/json/gen/*.lua; do
  name=$(basename "$f" .lua)
  lua5.4 -e "dofile'scripts/cjson-as-json.lua'" "$f" "$seed" "$count" > "$out/want" 2>&1
  "$MOONLET" "$f" "$seed" "$count" > "$out/got" 2>&1
  if cmp -s "$out/want" "$out/got"; then
    echo "same $name: $(tail -1 "$out/want")"
  else
    bad=$((bad+1))
    cp "$out/want" "$keep/$name-$seed.lua5.4"; cp "$out/got" "$keep/$name-$seed.moonlet"
    echo "DIFF $name"; diff -a "$out/want" "$out/got" | head -12
  fi
done
rm -rf "$out"
echo "jsondiff: seed $seed, $count each, $bad differ"
[ $bad -eq 0 ]
