# Writing a library

A library is a table of host functions. The engine's own libraries are held to the step and memory limits. This chapter shows how a host library is held to them too, so that a script cannot get past them through it.

## Registering

moonlet has no `require`. Set the library's table as a global, or give scripts a `require` of your own that returns it. Put it in `lua.loaded()` too, the table of loaded modules (C Lua's `package.loaded`): a function of it called with no name is then named after it in a bad argument's message and in a traceback, as C Lua names its own libraries' functions.

```rust
use moonlet::{Lua, Table};

fn open_text(lua: &Lua) -> moonlet::Result<Table> {
    let lib = lua.create_table()?;
    lib.set(
        "words",
        lua.create_function(|_, s: moonlet::String| {
            Ok(s.as_bytes().split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty()).count())
        })?,
    )?;
    Ok(lib)
}

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let text = open_text(&lua)?;
    lua.globals().set("text", &text)?;
    lua.loaded()?.set("text", &text)?;
    assert_eq!(lua.load("return text.words('to be or not')").eval::<i64>()?, 4);
    let e: String = lua.load("return select(2, pcall(text.words))").eval()?;
    assert_eq!(e, "bad argument #1 to 'text.words' (string expected, got no value)");
    Ok(())
}
```

## Steps

A host function's work counts against the step limit only if it says so. `Lua::charge_steps(n)` charges `n` steps to the call that runs it. Charge at the rates the engine's library functions use:

| Work | Rate |
|---|---|
| bytes built (a result, a copy) | a step per KB |
| bytes read through, parsed or searched | a step per 64 bytes |
| anything else | what the same work written in Lua would cost: a step per loop round or call |

- **Past the limit,** `charge_steps` returns `Error::StepLimit`. Return it (`?`): the script stops, as at the engine's own limit.
- **Long work:** charge as it goes, in pieces, so the limit stops it early rather than after the fact.
- **No limit, or no call:** charging costs nothing and fails nothing.
- **In a pausable call,** the steps charged count toward the slice too ([Pausing](06-pausing.md)).

## Memory

What a host function holds in Rust memory is not counted. To build a result (an encoder's text, say), use a `Buffer` from `Lua::create_buffer`:
- its bytes count against the memory limit while it holds them;
- it charges a step for each KB pushed;
- `take_string` makes the Lua string at the end.

Past the memory limit, `push` returns `Error::MemoryError`, which the script sees as "not enough memory".

```rust
use moonlet::{Error, Lua};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let hex = lua.create_function(|lua, s: moonlet::String| {
        let bytes = s.as_bytes();
        lua.charge_steps(bytes.len() as u64 / 64)?; // read through
        let mut out = lua.create_buffer()?; // charges as it builds
        for b in bytes {
            out.push(format!("{b:02x}").as_bytes())?;
        }
        out.take_string()
    })?;
    lua.globals().set("hex", hex)?;
    assert_eq!(lua.load("return hex('moon')").eval::<String>()?, "6d6f6f6e");

    lua.set_memory_limit(1 << 20)?;
    let (ok, e): (bool, String) = lua.load("return pcall(hex, string.rep('x', 300000))").eval()?;
    assert_eq!((ok, e.as_str()), (false, "not enough memory"));

    lua.set_memory_limit(0)?;
    lua.set_step_limit(Some(10_000));
    let e = lua.load("hex(string.rep('x', 1 << 20))").exec().unwrap_err();
    assert!(matches!(e, Error::StepLimit));
    Ok(())
}
```

## Errors

A host function returns errors with `Lua::error_with_position`, so they carry the script's position as library errors do. Arguments that do not convert are reported for you ([Errors](05-errors.md)).

moonlet does not catch panics. A panic in a host function unwinds into the host's own code. Return an error instead.

## Objects

There is no userdata. A host object is a table:
- its methods are host functions;
- the Rust state they share is captured in their closures;
- when the collector frees the table and its functions, the closures are dropped, and the Rust state with them.

```rust
use moonlet::{Lua, Table, Value};
use std::cell::Cell;
use std::rc::Rc;

fn new_counter(lua: &Lua) -> moonlet::Result<Table> {
    let count = Rc::new(Cell::new(0i64));
    let object = lua.create_table()?;
    let c = count.clone();
    object.set(
        "add",
        lua.create_function(move |_, (_self, n): (Value, i64)| {
            c.set(c.get().saturating_add(n));
            Ok(())
        })?,
    )?;
    object.set("get", lua.create_function(move |_, _self: Value| Ok(count.get()))?)?;
    Ok(object)
}

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    lua.globals().set("counter", lua.create_function(|lua, ()| new_counter(lua))?)?;
    let n: i64 = lua
        .load("local c = counter() c:add(2) c:add(3) return c:get()")
        .eval()?;
    assert_eq!(n, 5);
    Ok(())
}
```

- **Captured handles are roots.** Do not capture the object's own table (or anything that leads back to the function) in a host function's closure. A handle the closure holds keeps what it holds alive, and the collector cannot see through Rust code. So a cycle through a closure is never freed while the state lives. Take the object as the method's `self` argument instead.
- **Metatables:** `Table::set_metatable` sets one directly. When an object's state can live in the table's own fields, a shared metatable whose `__index` holds the methods saves a function per object. A `__metatable` field keeps scripts from reading or changing the metatable; it does not stop the host.

## Sentinels and identity

Handles compare by identity ([Values](02-values.md)). A unique table works as a sentinel, as a JSON library's `null` would:

```rust
use moonlet::{Lua, Value};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let null = lua.create_table()?;
    lua.globals().set("null", &null)?;
    let check = null.clone();
    let is_null = lua.create_function(move |_, v: Value| Ok(v.as_table() == Some(&check)))?;
    lua.globals().set("is_null", is_null)?;
    assert!(lua.load("return is_null(null)").eval::<bool>()?);
    assert!(!lua.load("return is_null({})").eval::<bool>()?);
    Ok(())
}
```

## Numbers as Lua writes them

`moonlet::number::format_g(x, precision)` writes a float as C's `%.<precision>g` does, as `string.format` writes it, with every digit exact. `tostring` uses a precision of 14, and adds `.0` to a float that would read back as an integer. A precision of 17 writes every float so that it reads back unchanged.

```rust
use moonlet::number::format_g;

fn main() {
    assert_eq!(format_g(0.1, 14), "0.1");
    assert_eq!(format_g(0.1, 17), "0.10000000000000001");
    assert_eq!(format_g(f64::INFINITY, 14), "inf");
}
```
