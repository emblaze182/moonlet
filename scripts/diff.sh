#!/usr/bin/env bash
# Runs each script in tests/diff (or those given) with lua5.4 and with
# moonlet and compares what they print, byte for byte (through files: a
# shell variable would drop zero bytes). Run by `./run diff`.
set -uo pipefail
MOONLET=${MOONLET:-/target/release/moonlet}
files=("$@")
[ ${#files[@]} -eq 0 ] && files=(tests/diff/*.lua)
out=$(mktemp -d)
bad=0
for f in "${files[@]}"; do
  # Error lines differ only in the program's name.
  lua5.4 "$f" 2>&1 | sed 's/^lua5\.4: //' > "$out/want"
  "$MOONLET" "$f" 2>&1 | sed 's/^moonlet: //' > "$out/got"
  if cmp -s "$out/want" "$out/got"; then
    echo "same $f"
  else
    echo "DIFF $f"; diff -a "$out/want" "$out/got" | head -20; bad=$((bad+1))
  fi
done
rm -rf "$out"
[ $bad -eq 0 ]
