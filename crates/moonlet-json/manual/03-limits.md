# Limits

moonlet-json is held to the state's limits as the engine's own libraries are. A script cannot get past the step limit, the memory limit or the host's stack through it. [Chapter 3 of moonlet's manual](../../moonlet/manual/03-limits.md) says how to choose the limits.

## Steps

`decode` charges a step for each token it reads, and one for each 64 bytes of text. `encode` charges a step for each value it writes, and each key it sorts. A large text costs about what a loop over its values would cost in Lua, and stops at the step limit as the loop would. A `__len` or `__index` that `encode` runs is held to the limit as any Lua code is.

## Memory

- **What it makes is counted:** the tables and strings of a decoded value are counted against the memory limit as the engine's own are.
- **What it holds while it works is counted too:** what the decoder holds in Rust (its stack of open arrays and objects, and the size of each) is counted for as long as the call runs.
- **Exact sizes:** before it makes anything, `decode` counts each array's and object's elements, so every table is made once, at its size. Decoding takes about the memory the result keeps, and no more.
- **The text `encode` writes is counted as it grows,** and so is its stack of open tables and sorted keys past the first 4 KB. Below that, a few KB a call are left out of the count: counting them costs more than writing a small text does.
- **Running out:** a call that would pass the limit fails with a memory error. `json` raises it; `json.safe` returns `nil` and `not enough memory`. Either way the state goes on, and what the call had made is collected.

## Depth

Arrays and objects nested deeper than `decode_max_depth` (1,000 by default) are an error, as in lua-cjson: `Found too many nested data structures (1001) at character 1001`. Tables nested deeper than `encode_max_depth` (1,000 too) are an error as well: `Cannot serialise, excessive nesting (1001)`. A table that holds itself ends there. Both keep their own stack instead of recursing, so a deep value cannot overflow the host's stack, whatever the setting.
