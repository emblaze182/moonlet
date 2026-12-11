#!/usr/bin/env bash
# Runs each script in tests/diff and tests/json (or those given) with lua5.4
# and with moonlet and compares what they print, byte for byte (through
# files: a shell variable would drop zero bytes). Run by `./run diff`.
#
# The scripts in tests/json load `json` and `json.safe`: moonlet-json in
# moonlet, lua-cjson in lua5.4, loaded under those names through loadlib so
# that the name cjson never enters package.loaded. Its `_NAME` is set to
# "json", the one difference by name alone. A script joins the default
# list when moonlet-json passes it.
set -uo pipefail
MOONLET=${MOONLET:-/target/release/moonlet}
files=("$@")
[ ${#files[@]} -eq 0 ] && files=(tests/diff/*.lua tests/json/decode.lua)
cjson='local p = package.searchpath("cjson", package.cpath)
for name, open in pairs{json = "luaopen_cjson", ["json.safe"] = "luaopen_cjson_safe"} do
  local f = assert(package.loadlib(p, open))
  package.preload[name] = function (...) local m = f(...) m._NAME = "json" return m end
end'
out=$(mktemp -d)
bad=0
for f in "${files[@]}"; do
  ref=(lua5.4)
  case $f in tests/json/*) ref=(lua5.4 -e "$cjson") ;; esac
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
