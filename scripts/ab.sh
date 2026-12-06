#!/usr/bin/env bash
# A/B: the last commit (/target/head) against the working tree, interleaved,
# best of 7 each, so machine noise hits both the same.
set -u
for b in "$@"; do
  ha=999999; hb=999999
  for r in 1 2 3 4 5 6 7; do
    s=$(date +%s%N); /target/head/release/moonlet tests/bench/$b.lua >/dev/null; e=$(( ($(date +%s%N)-s)/1000000 )); [ $e -lt $ha ] && ha=$e
    s=$(date +%s%N); /target/release/moonlet tests/bench/$b.lua >/dev/null; e=$(( ($(date +%s%N)-s)/1000000 )); [ $e -lt $hb ] && hb=$e
  done
  echo "$b: head $ha ms, now $hb ms"
done
