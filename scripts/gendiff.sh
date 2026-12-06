#!/usr/bin/env bash
# Generated differential tests (testing rule 3): programs from the fuzzer's
# grammar, run by lua5.4 and by moonlet, outputs compared byte for byte
# (through files: a shell variable would drop zero bytes). Run by
# `./run gendiff [count] [seed]`. Programs that differ are kept in
# /target/fuzz/gendiff-differ.
set -uo pipefail
count=${1:-200}
seed=${2:-$(date +%s)}
/target/release/moonlet-fuzz gendiff --count "$count" --seed "$seed" --out /target/fuzz >/dev/null
keep=/target/fuzz/gendiff-differ
mkdir -p "$keep"
out=$(mktemp -d)
bad=0
shopt -s nullglob
programs=(/target/fuzz/gendiff/gen-"$seed"-*.lua)
if [ ${#programs[@]} -ne "$count" ]; then
  echo "gendiff: $count programs asked for, ${#programs[@]} written"; exit 1
fi
for f in "${programs[@]}"; do
  # A time limit: a generated loop may run for ever in both engines.
  timeout 20 lua5.4 "$f" 2>&1 | sed 's/^lua5\.4: //' > "$out/want"
  timeout 20 /target/release/moonlet "$f" 2>&1 | sed 's/^moonlet: //' > "$out/got"
  # C Lua checks math.fmod's two arguments inside one C call, and C leaves
  # the order of a call's arguments to the compiler: built by GCC for
  # x86-64, C Lua names the second when both are bad; built for ARM, the
  # first, as moonlet does on every platform. Outputs that differ only
  # there are the same (one bad argument is compared in tests/diff/errors.lua).
  fold="s/bad argument #[12] to 'math[.]fmod' [(][^)]*[)]/bad argument to 'math.fmod'/g"
  if ! cmp -s "$out/want" "$out/got" \
     && ! cmp -s <(sed -E "$fold" "$out/want") <(sed -E "$fold" "$out/got"); then
    bad=$((bad+1)); cp "$f" "$keep/"
    echo "DIFF $f"; diff -a "$out/want" "$out/got" | head -8
  fi
done
rm -rf "$out"
echo "gendiff: seed $seed, $count programs, $bad differ"
[ $bad -eq 0 ]
