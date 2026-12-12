#!/usr/bin/env bash
# Runs each script in tests/diff and tests/json (or those given) with lua5.4
# and with moonlet and compares what they print, byte for byte (through
# files: a shell variable would drop zero bytes). Run by `./run diff`.
#
# The scripts in tests/json load `json` and `json.safe`: moonlet-json in
# moonlet, lua-cjson in lua5.4, loaded under those names by
# scripts/cjson-as-json.lua. A script joins the default list when
# moonlet-json passes it.
set -uo pipefail
MOONLET=${MOONLET:-/target/release/moonlet}
files=("$@")
[ ${#files[@]} -eq 0 ] && files=(tests/diff/*.lua tests/json/decode.lua tests/json/encode.lua tests/json/safe.lua tests/json/settings.lua tests/json/names.lua)
out=$(mktemp -d)
bad=0
for f in "${files[@]}"; do
  ref=(lua5.4)
  case $f in tests/json/*) ref=(lua5.4 -e "dofile'scripts/cjson-as-json.lua'") ;; esac
  # Error lines differ only in the program's name.
  "${ref[@]}" "$f" 2>&1 | sed 's/^lua5\.4: //' > "$out/want"
  "$MOONLET" "$f" 2>&1 | sed 's/^moonlet: //' > "$out/got"
  if cmp -s "$out/want" "$out/got"; then
    echo "same $f"
  else
    echo "DIFF $f"; diff -a "$out/want" "$out/got" | head -20; bad=$((bad+1))
  fi
done
rm -rf "$out"
[ $bad -eq 0 ]
