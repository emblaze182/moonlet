# Values

## The types

A Lua value reaches Rust as a `moonlet::Value`:

| Lua | `Value` |
|---|---|
| nil | `Nil` |
| boolean | `Boolean(bool)` |
| integer | `Integer(i64)` |
| float | `Number(f64)` |
| string | `String(moonlet::String)` |
| table | `Table(moonlet::Table)` |
| function | `Function(moonlet::Function)` |
| coroutine | `Thread(moonlet::Thread)` |

Lua 5.4 numbers have two subtypes, and they stay apart: `1` is an integer and `1.0` a float. There is no userdata. A host gives scripts its objects as tables with metatables, and host functions ([Writing a library](07-libraries.md)).

`Value` has `type_name`, `is_nil`, `as_integer`, `as_number`, `as_str`, `as_table` and the like.

## Conversions

Most code never touches `Value`. Host function arguments, `get`, `call` and `eval` convert to the Rust type you name, and what goes the other way converts from it.

| Rust | From Lua | To Lua |
|---|---|---|
| `bool` | Lua's truth: all but nil and false is true | a boolean |
| `i8` … `i64`, `u8` … `u64`, `isize`, `usize` | an integer, a float with an integer value (`3.0`), or a string that reads as one (`"10"`); out of range is an error | an integer, or a float if it does not fit an `i64` |
| `f32`, `f64` | a number, or a string that reads as one | a float |
| `String` (and `&str` to Lua) | a string or a number, which must be UTF-8 | a string |
| `Vec<u8>` (and `&[u8]` to Lua) | a string or a number, as bytes | a string |
| `moonlet::String` | a string or a number, as bytes | a string |
| `Option<T>` | `None` for nil, else as `T` | nil for `None` |
| `Table`, `Function`, `Thread` | that type only | itself |
| `Value` | anything | itself |

Several values pass as a tuple (up to 12), or `()` for none. Any number of them pass as a `MultiValue` (a list of `Value`s), or a `Variadic<T>` when they all have one type. A host function's arguments may be one of those. Unlike mlua's, a `Variadic` cannot end a tuple; take a `MultiValue` and convert its values yourself.

```rust
use moonlet::{Lua, Variadic};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let sum = lua.create_function(|_, nums: Variadic<f64>| Ok(nums.iter().sum::<f64>()))?;
    let label = lua.create_function(|_, (name, n): (Option<String>, i64)| {
        Ok(format!("{}={n}", name.unwrap_or_else(|| "x".into())))
    })?;
    lua.globals().set("sum", sum)?;
    lua.globals().set("label", label)?;
    assert_eq!(lua.load("return sum(1, 2, '3.5')").eval::<f64>()?, 6.5);
    assert_eq!(lua.load("return label(nil, 3.0)").eval::<String>()?, "x=3");
    Ok(())
}
```

When a host function's argument does not convert, the script gets an error that reads as a library function's bad argument does:

```rust
use moonlet::Lua;

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let port = lua.create_function(|_, n: u16| Ok(n))?;
    lua.globals().set("port", port)?;
    let (ok, e): (bool, String) = lua
        .load("return pcall(function() return port(70000) end)")
        .set_name("=config")
        .eval()?;
    assert!(!ok);
    assert_eq!(e, "config:1: bad argument #1 to 'port' (value out of range)");
    Ok(())
}
```

## Strings are bytes

Lua strings are bytes, not text. A `moonlet::String` holds them as they are:
- `as_bytes` gives the bytes;
- `to_str` gives a `&str`, or an error if they are not UTF-8;
- `to_string_lossy` replaces what is not UTF-8.

It shares the bytes with the state and holds nothing else of it, so keeping one keeps nothing alive in the state. Ask for a Rust `String` only where text must be UTF-8. Where any bytes are allowed, ask for a `moonlet::String` or a `Vec<u8>`.

## Tables

```rust
use moonlet::{Lua, Value};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let t = lua.create_table_from([("name", "moonlet"), ("kind", "engine")])?;
    let list = lua.create_sequence_from([10, 20, 30])?;
    list.push(40)?;
    assert_eq!(list.len()?, 4);

    let mut total = 0;
    for v in list.sequence_values::<i64>() {
        total += v?;
    }
    assert_eq!(total, 100);

    // `pairs` visits the entries in no set order.
    let mut keys = Vec::new();
    for pair in t.pairs::<String, Value>() {
        keys.push(pair?.0);
    }
    keys.sort();
    assert_eq!(keys, ["kind", "name"]);

    // get and set use metamethods; raw_get and raw_set do not.
    let defaults = lua.create_table_from([("color", "blue")])?;
    t.set_metatable(Some(lua.create_table_from([("__index", defaults)])?))?;
    assert_eq!(t.get::<String>("color")?, "blue");
    assert!(t.raw_get::<Value>("color")?.is_nil());
    Ok(())
}
```

- `get`, `set`, `len`, `push` and `contains_key` use metamethods (`__index`, `__newindex`, `__len`), as the same operations in Lua would.
- `raw_get`, `raw_set`, `raw_len`, `is_empty`, `pairs` and `sequence_values` do not.
- `metatable` and `set_metatable` read and set a table's metatable directly. A `__metatable` field, which protects it from scripts, does not stop the host.

## Identity

Two handles are equal (`==`) when they hold the same object, as Lua's `rawequal` compares; `__eq` is never asked. This holds for `Table`, `Function` and `Thread`.

```rust
fn main() -> moonlet::Result<()> {
    let lua = moonlet::Lua::new();
    let a: moonlet::Table = lua.load("t = {} return t").eval()?;
    let b: moonlet::Table = lua.globals().get("t")?;
    assert!(a == b);
    assert!(a != lua.create_table()?);
    Ok(())
}
```
