# Speed and memory

How long scripts take and how much memory they hold, against C Lua 5.4.7 on the same machine. Anyone can measure this again: `./run speed` and `./run mem` in the repository print these numbers.

## Speed

@SPEED_SOURCE@ Each bar is moonlet's time divided by C Lua's, the best of three runs each: shorter is faster, and the dashed line is C Lua's time.

@SPEED_CHART@

@SPEED_TABLE@

Benchmarks of a few dozen milliseconds are rough: one millisecond more or less moves their ratio.

@JSON@

## Memory

@MEMORY_SOURCE@ What each thing holds, after two full collections. The fresh state is the command-line runner's, with `os` and `debug` open too; [the one `Lua::new()` makes](../crates/moonlet/manual/01-getting-started.md#one-state-one-thread) holds a little less. "Kept" is what stays after compiling that much source, or after making that many coroutines; "real peak" is the most the process held meanwhile, above that of an empty script.

@MEMORY_TABLE@

## Version 0.1.0

The first release, measured on 2026-12-06 on Apple silicon under Docker:

| Benchmark | What it does | C Lua | moonlet | moonlet / C Lua |
|---|---|---|---|---|
| `strings.lua` | builds and compares strings, `table.concat` | 56 ms | 37 ms | 0.66× |
| `tables.lua` | array fill and read, string keys, `pairs` | 111 ms | 91 ms | 0.82× |
| `loop.lua` | numeric `for`, `+` and `%` | 162 ms | 134 ms | 0.83× |
| `add2.lua` | two additions per iteration | 308 ms | 278 ms | 0.90× |
| `patterns.lua` | `find`, `match`, `gmatch`, `gsub` over a log | 123 ms | 115 ms | 0.93× |
| `methods.lua` | method calls, small tables with a metatable | 277 ms | 270 ms | 0.97× |
| `add1.lua` | one addition per iteration | 179 ms | 181 ms | 1.01× |
| `tail.lua` | a loop by tail recursion | 128 ms | 129 ms | 1.01× |
| `libcalls.lua` | `math.abs`, `string.byte`, `select` from Lua | 314 ms | 364 ms | 1.16× |
| `fib.lua` | recursive calls | 20 ms | 24 ms | 1.20× |
| `empty.lua` | an empty numeric `for` | 130 ms | 163 ms | 1.25× |

Eighteen more benchmarks, each on one thing programs do often, ran between 0.7× (`table.concat`, `table.sort`) and about 1.6× C Lua's time (closures, `pcall`, `tostring`, `gsub`), with inheritance chains at 1.8× and `load` at about 2.2× to 2.7×. They ran for a tenth of a second or less, so those ratios are rough. Of all 29, 22 ran within 1.3× of C Lua's time or faster. The slowest were calls (`fib`, closures, `pcall`), inheritance chains, `load`, `tostring` and `gsub`.

Calling a script's handler from the host ([host_calls.rs](https://github.com/emblaze182/moonlet/blob/main/crates/moonlet/examples/host_calls.rs)) took 70 ns with four arguments, and 167 ns for a handler that compares a string and calls a host function.
