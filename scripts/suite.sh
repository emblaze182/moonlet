#!/usr/bin/env bash
# Runs each file of the official Lua 5.4.7 test suite (/opt/lua-tests in
# the image) with moonlet and reports which pass. A file passes when it
# runs to its end without error. Run by `./run suite`.
# The output must match tests/suite.expected, failures included: a file
# that fails at an earlier line than before is a regression too. When a
# change makes more pass, update that file. Files that fail for what
# moonlet leaves out by design also run with those parts set aside (below).
set -uo pipefail
PROJECT=$PWD
EXPECTED=${EXPECTED:-$PROJECT/tests/suite.expected}
MOONLET=${MOONLET:-/target/release/moonlet}
SUITE=${SUITE:-/opt/lua-tests}
cd "$SUITE"
pass=0; fail=0
{
for f in *.lua; do
  [ "$f" = all.lua ] && continue
  if [ "$f" = big.lua ]; then
    # As all.lua runs it: inside a coroutine, which it yields from.
    out=$(timeout 120 "$MOONLET" -e "local f = coroutine.wrap(assert(loadfile('big.lua'))) assert(f() == 'b') assert(f() == 'a')" 2>&1 >/dev/null); code=$?
  else
    out=$(timeout 120 "$MOONLET" "$f" 2>&1 >/dev/null); code=$?
  fi
  if [ $code -eq 0 ]; then
    echo "PASS $f"; pass=$((pass+1))
  else
    echo "FAIL $f: $(echo "$out" | head -1 | cut -c1-150)"; fail=$((fail+1))
  fi
done
echo "suite: $pass passed, $fail failed"
# Failing files run again with only what moonlet leaves out set aside (the
# debug library's hooks and upvalues, io's files, string.dump): each
# tests/suite-parts/<file>.sed comments out those lines, and says why. The
# rest of the file must run to its end, as the whole file must above.
parts=$(mktemp -d)
for trim in "$PROJECT"/tests/suite-parts/*.sed; do
  f=$(basename "$trim" .sed).lua
  sed -f "$trim" "$f" > "$parts/$f"
  if out=$(timeout 120 "$MOONLET" "$parts/$f" 2>&1 >/dev/null); then
    echo "PASS part of $f"
  else
    echo "FAIL part of $f: $(echo "$out" | head -1 | sed "s|$parts/||" | cut -c1-150)"
  fi
done
rm -rf "$parts"
} | tee /tmp/suite.out
if ! diff -u "$EXPECTED" /tmp/suite.out; then
  echo "suite: the results differ from tests/suite.expected (above)"
  exit 1
fi
