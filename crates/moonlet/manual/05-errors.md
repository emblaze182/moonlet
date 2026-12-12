# Errors

## What the host gets

Every call returns `moonlet::Result`, whose error is a `moonlet::Error`:

| Variant | When |
|---|---|
| `SyntaxError { message, incomplete_input }` | the source does not compile; `incomplete_input` is true when more text could make it valid (a prompt that reads line by line keeps reading) |
| `RuntimeError(message)` | an error raised while running, with its position |
| `MemoryError(message)` | the memory limit |
| `StepLimit` | the step limit |
| `FromLuaConversionError`, `ToLuaConversionError` | a value did not convert to the type asked for |
| `BadArgument { pos, cause }` | a host function's argument was wrong ([below](#what-a-script-sees-of-a-host-functions-error)) |
| `StateUnavailable(why)` | the state is gone or closed, or busy with a call that does not allow this one |
| `External(error)` | an error of the host's own, passed through |

Its `Display` adds what kind of error it is ("runtime error: ..."). Match the variant to get the message alone:

```rust
use moonlet::{Error, Lua};

fn main() {
    let lua = Lua::new();
    match lua.load("local x\nreturn x.field").set_name("=report").exec() {
        Err(Error::RuntimeError(m)) => {
            assert_eq!(m, "report:2: attempt to index a nil value (local 'x')")
        }
        other => panic!("{other:?}"),
    }
    match lua.load("if x then").set_name("=prompt").exec() {
        Err(Error::SyntaxError { message, incomplete_input }) => {
            assert!(incomplete_input);
            assert_eq!(message, "prompt:1: 'end' expected near <eof>");
        }
        other => panic!("{other:?}"),
    }
}
```

An error value that is not a string or a number (`error({code = 7})`) reaches the host as `RuntimeError("(error object is a table value)")`. A script that wants the host to see more raises a string.

## Chunk names

Messages show a chunk's name as C Lua does:

| `set_name` | In messages |
|---|---|
| `"=report"` | `report:2:` |
| `"@jobs/report.lua"` | `jobs/report.lua:2:` |
| anything else | `[string "..."]:2:`, the name in quotes |
| none | `[string "..."]:2:`, with the source's first line as the name |

## What a script sees of a host function's error

| The host function returns | The script sees |
|---|---|
| `Err(Error::runtime("disk full"))` | `disk full`: the message alone |
| `Err(lua.error_with_position("disk full"))` | `job:3: disk full`: with the position of the Lua code that called it, as Lua's own library functions raise errors |
| an argument that does not convert, or `Err(Error::BadArgument { pos, cause })` | `job:3: bad argument #1 to 'save' (string expected, got table)` |
| `Err(Error::MemoryError(_))` | `not enough memory`, as the engine's own memory error |
| `Err(Error::StepLimit)` | nothing: the script stops, as at the engine's own step limit |
| `Err(Error::external(e))` | `e`'s message |

```rust
use moonlet::{Error, Lua};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let save = lua.create_function(|lua, (name, size): (String, i64)| {
        if size < 0 {
            return Err(lua.error_with_position("size must not be negative"));
        }
        if name.is_empty() {
            return Err(Error::runtime("empty name"));
        }
        Ok(true)
    })?;
    lua.globals().set("save", save)?;
    let (a, b, c): (String, String, String) = lua
        .load(
            "local a = select(2, pcall(function() save('log', -1) end))
             local b = select(2, pcall(function() save('', 1) end))
             local c = select(2, pcall(function() save({}, 1) end))
             return a, b, c",
        )
        .set_name("=job")
        .eval()?;
    assert_eq!(a, "job:1: size must not be negative");
    assert_eq!(b, "empty name");
    assert_eq!(c, "job:3: bad argument #1 to 'save' (string expected, got table)");
    Ok(())
}
```

A host function called with no name, such as an argument passed along or through `pcall`, is named as C Lua names one: where it is found among the loaded modules (`Lua::loaded()`), `'text.words'` for the field `words` of a module loaded as `text`, and a global function by its name. Found nowhere, it is `'?'`. The search runs only when such a message or a traceback is made, and its work counts against the step limit.

If the error is not caught, the call from the host ends with it:
- an error the host function returned comes back as the same variant (`External` with the same error inside);
- a bad argument comes back as a `RuntimeError` with the whole message.

## In scripts

`pcall` and `xpcall` catch runtime errors, memory errors and stack overflows, as in C Lua. They do not catch the step limit. After an error the state stays usable, whether a script caught the error or the call from the host ended with it.
