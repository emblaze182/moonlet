# Getting started

## Adding moonlet

moonlet is not on crates.io yet. Depend on it through git, at the release tag:

```toml
[dependencies]
moonlet = { git = "https://github.com/emblaze182/moonlet", tag = "v0.1.0" }
```

`v0.1.0` lacks the work done since, which the [changelog](https://github.com/emblaze182/moonlet/blob/main/CHANGELOG.md) lists under "Unreleased". This manual describes `main`: to use that, write `branch = "main"` in place of `tag = "v0.1.0"`.

`main` needs Rust 1.95 or later, and `v0.1.0` needs 1.85. moonlet has no dependencies of its own, no build script and no C code.

## A first program

```rust
use moonlet::{Function, Lua, LuaOptions, StdLib};

fn main() -> moonlet::Result<()> {
    // The base library is always there; these three are added.
    let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH, LuaOptions::new())?;
    lua.set_memory_limit(16 << 20)?; // bytes: all the state holds
    lua.set_step_limit(Some(1_000_000)); // for each call from the host

    let greet = lua.create_function(|_, name: String| Ok(format!("hello, {name}")))?;
    lua.globals().set("greet", greet)?;

    lua.load("function handler(who) return greet(who) end")
        .set_name("=handler")
        .exec()?;
    let handler: Function = lua.globals().get("handler")?;
    assert_eq!(handler.call::<String>("world")?, "hello, world");
    Ok(())
}
```

- **`Lua::new_with`** makes a state with the libraries asked for, and no limits. `Lua::new()` has the safe libraries (string, table, math, utf8 and coroutine) and no limits either; use it for trying things out, not for scripts you do not trust. [Limits](03-limits.md) says how to choose limits, and [Sandboxing](04-sandboxing.md) which libraries to open.
- **`create_function`** turns a Rust closure into a Lua function. Its arguments arrive converted to the types the closure names (here a `String`), and what it returns goes back as the results ([Values](02-values.md)).
- **`load`** takes source text, and `set_name` names the chunk in error messages ([Errors](05-errors.md)). The chunk then runs in one of four ways:
  - `exec` runs it;
  - `eval` runs it and converts its results;
  - `call` runs it with arguments, which it sees as `...`;
  - `into_function` compiles it without running it.

## Calls both ways

```rust
use moonlet::{Function, Lua, Table};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();

    // Arguments go in as a tuple, and results come back as one.
    let (sum, product): (i64, i64) = lua
        .load("local a, b = ... return a + b, a * b")
        .call((6, 7))?;
    assert_eq!((sum, product), (13, 42));

    // A host function may call back into Lua.
    let twice = lua.create_function(|_, f: Function| {
        let once: i64 = f.call(())?;
        Ok(once * 2)
    })?;
    lua.globals().set("twice", twice)?;
    let n: i64 = lua
        .load("local k = 0 return twice(function() k = k + 1 return k end)")
        .eval()?;
    assert_eq!(n, 2);

    // Tables are shared, not copied.
    let config: Table = lua.load("config = {port = 8080} return config").eval()?;
    config.set("port", 9090)?;
    assert_eq!(lua.load("return config.port").eval::<u16>()?, 9090);
    Ok(())
}
```

## One state, one thread

A state is used from one thread: `Lua` is neither `Send` nor `Sync`. Cloning a `Lua` gives another handle to the same state. A program that runs scripts on several threads gives each thread its own states.

A handle (`Table`, `Function`, `Thread`) keeps what it holds alive in the state for as long as the host holds it; dropping the handle lets the collector free it. A handle may outlive its state, and calls through it then fail with `Error::StateUnavailable`, nothing worse.

A new state (`Lua::new()`, with every library but `os` and `debug`) holds 42 KB, as `used_memory()` counts it. This was measured on 2026-12-19 on a 64-bit machine.

Before running a script you did not write, read [Limits](03-limits.md).
