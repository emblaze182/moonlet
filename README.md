# moonlet

A Lua 5.4 engine written entirely in safe Rust (`#![forbid(unsafe_code)]`, no C, no dependencies), to embed in Rust programs. Its embedding API is shaped like [mlua](https://crates.io/crates/mlua)'s, so a program that uses mlua changes little.

**Status: 0.1.0, the first release (2026-12-06).** The language, the libraries, coroutines and the collector are done. The speed work goes on: 22 of the 29 benchmarks already run within 1.3× of C Lua's time or faster, and the rest is being closed (see [Speed](#speed)). Until 1.0, a minor version (0.2, 0.3, ...) may change the API; the [changelog](CHANGELOG.md) says what changed.

```rust
use moonlet::{Function, Lua, LuaOptions, StdLib};

let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH, LuaOptions::new())?;
lua.set_memory_limit(16 << 20)?;      // bytes, counted exactly
lua.set_step_limit(Some(1_000_000));  // per call from the host; pcall cannot catch it
let greet = lua.create_function(|_, name: String| Ok(format!("hello, {name}")))?;
lua.globals().set("greet", greet)?;
lua.load("function handler(who) return greet(who) end").set_name("example.lua").exec()?;
let handler: Function = lua.globals().get("handler")?;
assert_eq!(handler.call::<String>("world")?, "hello, world");
```

A call can also pause and resume: it runs a slice of steps at a time, and the script can wait for the host (an event, say) without a thread.

```rust
use moonlet::{Lua, Poll};

let lua = Lua::new();
lua.globals().set("wait", lua.yield_function()?)?;
let handler: moonlet::Function =
    lua.load("return function() local event = wait('ready') return 'got ' .. event end").eval()?;
let mut call = handler.start(())?;
let Poll::Yielded(asked) = call.resume((), Some(10_000))? else { unreachable!() };
// ... later, when the event has come:
let Poll::Done(results) = call.resume("connect", Some(10_000))? else { unreachable!() };
```

## Using it

moonlet is not on crates.io yet. Depend on it through git, at a release tag:

```toml
[dependencies]
moonlet = { git = "https://github.com/emblaze182/moonlet", tag = "v0.1.0" }
```

It needs Rust 1.95 or later and nothing else: no C compiler, no build script, no dependencies. `cargo doc --open` in a project that uses it shows the API documentation, every public item documented.

The [manual](crates/moonlet/manual/README.md) shows how to run scripts, give them functions, keep them within limits, pause them and write libraries for them, with examples that run as tests.

## What it promises

- **A script cannot crash, hang or exhaust its host.** No panic is reachable from a script or from source bytes. Deep recursion is a Lua "stack overflow" error. Deeply nested source is refused. Memory and steps are limited by the engine itself, and fuzzing (`./run fuzz`) checks it.
- **Lua calls never use the Rust stack.** The VM keeps its own frames. That is what makes deep recursion safe, and coroutines and pausable calls cheap.
- **The results are C Lua's.** The official test suite, and differential tests against C Lua 5.4.7, many of them generated (`./run gendiff`), are the judges.
- **A state is used from one thread.** It is neither `Send` nor `Sync`.

## What works

- The whole of Lua 5.4: the grammar with C Lua's error messages, integer and float semantics as the manual gives them, tables, closures, varargs, `goto`, metatables and every metamethod, `pcall`/`xpcall`/`error`, to-be-closed variables, coroutines.
- The libraries: base (with `load` and `warn`), `string` with patterns, `format` and `pack`, `table`, `math`, `utf8`, `coroutine`, `debug` (all of C Lua's but the interactive `debug.debug`: `traceback`, `getinfo`, `getlocal`, `setlocal`, `sethook`, `gethook`, the upvalue functions, `getmetatable` and `setmetatable` for every type, `getregistry`; off by default, as a sandbox leaves it out), and the harmless part of `os` (`time`, `clock`, `date`, `difftime`, a "C"-only `setlocale`; off by default).
- An incremental garbage collector (steps of under a millisecond with millions of live objects), weak tables with ephemerons, finalizers (`__gc`, and `Lua::close()` to run them all at the end), exact memory counting.
- The embedding API, shaped like mlua's (states, globals, host functions with typed arguments, byte strings, tables walked and built from the host, chunks with their own environment, calls, coroutines driven by the host with `create_thread`/`resume`/`status`), with pausable calls. A host function's bad argument reads as a library function's does: `f.lua:3: bad argument #1 to 'send' (string expected, got table)`.
- What a library outside the engine needs to be held to the same limits as the engine's own: `Lua::charge_steps` charges its work against the step limit, a `Buffer` counts what it builds against the memory limit, `Lua::error_with_position` raises errors with the caller's position, and `moonlet::number::format_g` writes numbers as `string.format` does. Tables' metatables can be read and set raw, and handles compare by identity.
- JSON for scripts, in a crate of its own beside the engine: [moonlet-json](crates/moonlet-json/README.md), with lua-cjson's interface, so a script written for lua-cjson runs by loading `json` for `cjson`. Held to the same limits as the engine's libraries, and compared with lua-cjson byte for byte on generated values and texts.

## Where it differs from C Lua

The differential tests compare output byte for byte; these differences are deliberate or allowed by the manual:

- **Order and identity:** `pairs` visits a table's hash part in another order (the manual leaves it open), addresses in `tostring` differ, and `#` on a table with holes may give another border than C Lua does.
- **Lua 5.4 as the manual defines it,** without the 5.3 compatibility of lua.org's default build: no `__le` from `__lt`, no `math.pow` and the like.
- **Limits are the engine's own:** 200,000 frames and a million stack slots (C Lua counts slots, so very deep recursion stops at another depth and a traceback skips another number of levels); `pcall` may nest as deep as calls do (C Lua stops at about 200 C levels); a `__call` chain stops at 2000; and every step, memory byte and compiled node counts against the host's limits.
- **Errors:** a host function called through an expression with no name is `'?'` in messages (C Lua searches the loaded modules for a name); a `__close` run because of an error runs above the function that failed, where C Lua first drops the frames down to the `pcall` (seen only by a traceback or `error(msg, 2)` inside such a `__close`).
- **Hooks:** a count hook counts moonlet's instructions, which are C Lua's for most code but not every expression (`x = a == b` takes other instructions). Line hooks report C Lua's lines.
- **Time:** `os.date` treats UTC as local time. `os.time` gives -1 for 1969-12-31 23:59:59, which C Lua refuses: the C library's `mktime` returns -1 for that second and for its errors alike.

## Not done, by design

`require` of files, `io`, binary chunks (`string.dump`), the C API, and userdata: a host gives scripts its objects as tables and host functions (the value types are nil, booleans, numbers, strings, tables and functions).

## Speed

Times against C Lua 5.4.7 on the same machine, Apple silicon under Docker (`./run speed`, 2026-12-06):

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

Eighteen more benchmarks, each on one thing programs do often, run between 0.7× (`table.concat`, `table.sort`) and about 1.6× C Lua's time (closures, `pcall`, `tostring`, `gsub`), with inheritance chains at 1.8× and `load` at about 2.2× to 2.7×. They run for a tenth of a second or less, so those ratios are rough. Calling a script's handler from the host (`examples/host_calls.rs`): 70 ns with four arguments, 167 ns for a handler that compares a string and calls a host function.

The aim is C Lua's own speed everywhere. The slowest now are calls (`fib`, closures, `pcall`), inheritance chains, `load`, `tostring` and `gsub`.

## Official test suite

24 of the 32 files of the Lua 5.4.7 suite pass. Of the others, most need `io`, binary chunks or the module system. Six of them (attrib, calls, db, errors, files, locals) also run with only those parts set aside, line by line, each with its reason (`tests/suite-parts`), and the rest of each passes. The suite runs with moonlet as it ships (the command-line runner loads every library, as `lua` does).

## Building and testing

Everything runs in Docker: `./run test`, `./run armv7` (the tests built for 32-bit ARM, run under emulation), `./run lint`, `./run suite` (the official suite), `./run diff` (output compared with C Lua 5.4.7), `./run gendiff` (generated programs compared), `./run fuzz parse|run|api|pause`, `./run speed` (against C Lua), `./run ab <benchmarks>` (the last commit against the working tree).

## Authorship

The code in this repository was written by Claude, an AI model made by Anthropic, at the direction of a private individual.

## Licence

MIT, see [LICENSE](LICENSE). The official Lua test suite used in testing is MIT too and keeps its notice.
