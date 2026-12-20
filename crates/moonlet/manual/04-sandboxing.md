# Sandboxing

A script reaches only what its globals hold. Whatever libraries are open, moonlet has none of these:
- `io` or file access;
- `require`;
- `os.execute`, `os.getenv` or `os.exit`;
- binary chunks;
- a C API, or userdata.

So a script cannot touch files, processes or the network unless a host function does it for the script.

## Libraries

The base library is always there: `assert`, `error`, `pcall`, `xpcall`, `print`, `type`, `tostring`, `tonumber`, `next`, `pairs`, `ipairs`, `select`, `rawget`, `rawset`, `rawequal`, `rawlen`, `setmetatable`, `getmetatable`, `load`, `collectgarbage`, `warn`, `_G` and `_VERSION`. The others are chosen with `StdLib` flags:

| Flag | Gives | In `ALL_SAFE` |
|---|---|---|
| `STRING` | `string`, and string methods (`s:upper()`) | yes |
| `TABLE` | `table` | yes |
| `MATH` | `math` | yes |
| `UTF8` | `utf8` | yes |
| `COROUTINE` | `coroutine` | yes |
| `OS` | `os.time`, `os.clock`, `os.date`, `os.difftime`, and `os.setlocale` for the "C" locale only: no files, processes or environment | no |
| `DEBUG` | `debug`, as in C Lua but for `debug.debug` and `debug.setcstacklimit` | no |

`Lua::new()` opens `ALL_SAFE`, and `StdLib::NONE` the base library alone. Leave `DEBUG` out for scripts you do not trust: it reaches into other functions' locals and upvalues, changes any value's metatable, and sets hooks.

## What to replace or take away

- **`print`** writes to the process's standard output. A program that runs scripts usually gives them its own `print` instead (below).
- **`load`** compiles source text (binary chunks are refused). What it compiles has the same reach and the same limits as the script, so it opens no hole. Take it away if scripts should not run code they build.
- **`collectgarbage`** lets a script run and tune the collector. Its work is charged to the script's steps.
- **Strings share one metatable:** string methods are looked up in the `string` table. A script that changes `string.format` changes it for every script in the same state.

```rust
use moonlet::{Lua, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = log.clone();
    lua.globals().set(
        "print",
        lua.create_function(move |_, text: moonlet::String| {
            sink.borrow_mut().push(text.to_string_lossy());
            Ok(())
        })?,
    )?;
    lua.globals().set("load", Value::Nil)?;

    lua.load("print('hello') print(tostring(load))").exec()?;
    assert_eq!(*log.borrow(), ["hello", "nil"]);
    Ok(())
}
```

## A state, or an environment, per script

The strongest separation is a state for each script, or for each tenant. A new state holds 41 KB, and has its own limits and its own globals; nothing one script does reaches another.

A lighter way is one state, and an environment for each script. `Chunk::set_environment` gives a chunk its own table for its globals:

```rust
use moonlet::{Lua, Table, Value};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let env = lua.create_table()?;
    env.set("string", lua.globals().get::<Table>("string")?)?;

    lua.load("x = string.upper('a')").set_environment(env.clone()).exec()?;
    assert_eq!(env.get::<String>("x")?, "A");
    assert!(lua.globals().get::<Value>("x")?.is_nil());

    // Nothing else is there: no `print`, no `load`, no `os`.
    let reach: Value = lua.load("return print or load").set_environment(env).eval()?;
    assert!(reach.is_nil());
    Ok(())
}
```

Environments share the state's limits, and whatever tables they share. Above, both see the same `string` table, and string methods work in every environment. Scripts that must not affect each other belong in separate states.

## Chunk names

Error messages carry the chunk's name, and any script can read the names of the chunks that called it (`error` with a level does). Name chunks without file paths you want to keep private: `=report`, not `@/srv/app/handlers/report.lua`.

## Finalizers, warnings and closing

- **Finalizers:** a table's `__gc` finalizer runs Lua code, but only inside a call from the host, under that call's limits. Host allocations and `gc_collect` can queue finalizers. They never invoke Lua themselves. With automatic collection running, the VM runs queued finalizers when it next enters Lua or resumes the script after a host function returns. A host function that calls Lua can therefore see finalizers run during that nested call. A host function that makes many finalizable objects in one call needs room for them until it returns.
- **Dropping a state** runs no Lua code at all. `Lua::close()` runs every finalizer once, under the limits, as C Lua's `lua_close` does.
- **Warnings** (`warn`, and errors in finalizers) go nowhere until the host sets a function for them with `set_warning_function`. They start off; scripts turn them on with `warn("@on")`.
