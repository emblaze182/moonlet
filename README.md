<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/logo/logo-dark.svg">
    <img src="site/logo/logo-light.svg" alt="moonlet" width="340">
  </picture>
</h1>

**A Lua 5.4 engine written entirely in safe Rust, to embed in Rust programs.**

[![ci](https://github.com/emblaze182/moonlet/actions/workflows/ci.yml/badge.svg)](https://github.com/emblaze182/moonlet/actions/workflows/ci.yml) [![licence: MIT](site/badges/licence.svg)](LICENSE) [![Rust: 1.95 or later](site/badges/rust.svg)](Cargo.toml) [![unsafe: forbidden](site/badges/unsafe.svg)](crates/moonlet/src/lib.rs)

[Site](https://emblaze182.github.io/moonlet/) · [Get started](https://emblaze182.github.io/moonlet/manual/01-getting-started.html) · [Recipes](https://emblaze182.github.io/moonlet/recipes.html) · [API](https://emblaze182.github.io/moonlet/api/moonlet/) · [Will my scripts run?](https://emblaze182.github.io/moonlet/compatibility.html) · [Can I trust it?](https://emblaze182.github.io/moonlet/trust.html) · [Speed](https://emblaze182.github.io/moonlet/speed.html)

- **Pure safe Rust.** `#![forbid(unsafe_code)]`, no C, no build script and no dependencies, so it builds wherever Rust's standard library does. CI tests it on 32-bit ARM too.
- **Limits for scripts you do not trust.** You say how much memory a state may hold and how many steps a call may run. The engine holds scripts to both, with [two known exceptions](#what-it-promises), and bounds how deep calls go. No panic is reachable from a script or from source text, and fuzzing checks it.
- **Calls that pause.** A call can run in slices, or wait for the host (an event, a reply), without threads or async.
- **C Lua's results.** 24 of the 32 files of the official test suite pass; most of the others need `io`, binary chunks or the module system. Scripts and generated programs are compared with C Lua 5.4.7, output byte for byte.

It is made for games and mods, plugin systems, configuration written in Lua, and rules or handlers that users write. The embedding API is shaped like [mlua](https://crates.io/crates/mlua)'s, so a program that uses mlua changes little.

## Quick start

moonlet is not on crates.io yet. Depend on it through git, at the release tag:

```toml
[dependencies]
moonlet = { git = "https://github.com/emblaze182/moonlet", tag = "v0.1.0" }
```

`v0.1.0` is the first release (2026-12-06): the language, the libraries, coroutines and the collector are done. It lacks the work since then, among it many fixes, less memory, 32-bit targets and [JSON](crates/moonlet-json/README.md); the [changelog](CHANGELOG.md) lists it under "Unreleased". To have that work now, write `branch = "main"` in place of `tag = "v0.1.0"`.

This page describes `main`. It needs Rust 1.95 or later (`v0.1.0`: 1.85) and nothing else. Until 1.0, a minor version (0.2, 0.3, ...) may change the API; the changelog says what changed.

### A script with limits and a host function

```rust
use moonlet::{Function, Lua, LuaOptions, StdLib};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH, LuaOptions::new())?;
    lua.set_memory_limit(16 << 20)?; // bytes
    lua.set_step_limit(Some(1_000_000)); // per call from the host; pcall cannot catch it

    // A Rust closure becomes a Lua function, its arguments converted.
    let greet = lua.create_function(|_, name: String| Ok(format!("hello, {name}")))?;
    lua.globals().set("greet", greet)?;

    lua.load("function handler(who) return greet(who) end")
        .set_name("example.lua")
        .exec()?;
    let handler: Function = lua.globals().get("handler")?;
    assert_eq!(handler.call::<String>("world")?, "hello, world");
    Ok(())
}
```

### A call that waits for the host

```rust
use moonlet::{Function, Lua, Poll};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    lua.globals().set("wait", lua.yield_function()?)?;
    let handler: Function = lua
        .load("return function() local event = wait('ready') return 'got ' .. event end")
        .eval()?;

    // Runs until the script waits, for 10,000 steps at most.
    let mut call = handler.start(())?;
    let Poll::Yielded(asked) = call.resume((), Some(10_000))? else {
        panic!("the script did not wait");
    };
    assert_eq!(asked[0].as_str(), Some("ready"));

    // Later, when the event has come, the script goes on with it.
    let Poll::Done(results) = call.resume("connect", Some(10_000))? else {
        panic!("the script did not end");
    };
    assert_eq!(results[0].as_str(), Some("got connect"));
    Ok(())
}
```

## Numbers

<!-- numbers: from site/data, compared by ./run site -->
| | moonlet | C Lua 5.4.7 |
|---|--:|--:|
| Time, geometric mean of 29 benchmarks (2026-12-15) | 1.07× | 1 |
| Benchmarks within 1.3× of C Lua's time, or faster | 25 of 29 | |
| The command-line runner's fresh state, all libraries (2026-12-15) | 46 KB | 25 KB |
| 100,000 records of three fields | 21.6 MB | 16.0 MB |
| Files of the official test suite that pass | 24 of 32 | 32 |
<!-- end of numbers -->

[Every benchmark](https://emblaze182.github.io/moonlet/speed.html), with the machine it ran on.

## What it promises

- **A script cannot crash its host, take more memory than allowed, or run on without end.** No panic is reachable from a script or from source bytes. Deep recursion is a Lua "stack overflow" error. Deeply nested source is refused. The engine itself holds scripts to the limits you set on memory and steps, and fuzzing (`./run fuzz`) checks it.
  - **Two known exceptions:**
    - unwinding a very deep stack can hold the host up for seconds, work the step limit does not count. [What triggers it, and for how long](https://emblaze182.github.io/moonlet/trust.html#a-known-exception);
    - compiling, and some library functions on large values, can pass the memory limit for a time. [How far](https://emblaze182.github.io/moonlet/trust.html#memory-past-the-limit).
- **Lua calls never use the Rust stack.** The VM keeps its own frames. That is what makes deep recursion safe, and coroutines and pausable calls cheap.
- **The results are C Lua's.** The official test suite, and differential tests against C Lua 5.4.7, many of them generated (`./run gendiff`), are the judges. [The known differences](https://emblaze182.github.io/moonlet/compatibility.html#where-it-differs-from-c-lua) are listed.
- **A state is used from one thread.** It is neither `Send` nor `Sync`.

## What is in it

- **The whole of Lua 5.4,** with C Lua's error messages, and its libraries: base, `string`, `table`, `math`, `utf8` and `coroutine`, and, off by default, `debug` and the harmless part of `os`.
- **JSON for scripts,** in a crate beside the engine: [moonlet-json](crates/moonlet-json/README.md), with lua-cjson's interface.
- **Left out by design:** `require` of files, `io`, binary chunks (`string.dump`), the C API, and userdata. A host gives scripts its objects as tables and host functions.

The [manual](crates/moonlet/manual/README.md) teaches embedding chapter by chapter, and its examples run as tests. `cargo doc --open` in a project that uses moonlet shows the API documentation for the version used there.

## Building and testing

Everything runs in Docker:

| Command | What it does |
|---|---|
| `./run check` | everything CI runs but the 32-bit tests |
| `./run test` | the tests |
| `./run armv7` | the tests built for 32-bit ARM, run under emulation |
| `./run lint` | format, clippy, dependency checks, the API docs |
| `./run suite` | the official suite |
| `./run diff` | output compared with C Lua 5.4.7 |
| `./run gendiff` | generated programs compared |
| `./run jsondiff` | moonlet-json compared with lua-cjson on generated texts |
| `./run fuzz parse\|run\|api\|json\|pause` | the fuzzer |
| `./run speed` | times against C Lua |
| `./run ab <benchmarks>` | the last commit against the working tree |
| `./run site` | the website: both manuals, the API docs, every link checked |

## Authorship

The code in this repository was written by two AI models, Claude, made by Anthropic, and ChatGPT, made by OpenAI, at the direction of a private individual.

## Licence

MIT, see [LICENSE](LICENSE). The official Lua test suite used in testing is MIT too and keeps its notice.
