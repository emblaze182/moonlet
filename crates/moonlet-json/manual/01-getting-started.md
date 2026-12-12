# Getting started

## Adding the crate

moonlet-json lives in moonlet's repository, beside the engine, and the engine does not depend on it: a program that wants JSON adds it and builds it in. Take both from the same git reference, so that Cargo builds one moonlet for both:

```toml
[dependencies]
moonlet = { git = "https://github.com/emblaze182/moonlet", branch = "main" }
moonlet-json = { git = "https://github.com/emblaze182/moonlet", branch = "main" }
```

Like the engine, it needs Rust 1.95 or later and has no other dependency, no build script and no C code.

## The two modules

`moonlet_json::open` makes the two modules of a state at once: `json`, which raises its errors as lua-cjson's `cjson` does, and `json.safe`, which reports them as `nil` and a message, as `cjson.safe` does. Made together, they share `json.null` and the other values a script compares with, so a value one decodes is recognised by the other.

moonlet has no `require`. Set the modules as globals, or give scripts a `require` that returns them. Either way, put them in `lua.loaded()` too, the table C Lua's `require` keeps its modules in: a function called with no name, through `pcall` say, is then named after its module in a bad argument's message and in a traceback, `'json.decode'`, as in C Lua.

```rust
use moonlet::{Error, Lua, Table, Value};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let modules = moonlet_json::open(&lua)?;
    let loaded: Table = lua.loaded()?;
    loaded.set("json", &modules.json)?;
    loaded.set("json.safe", &modules.safe)?;

    // As a global:
    lua.globals().set("json", &modules.json)?;
    let n: i64 = lua.load(r#"return json.decode('{"a": [1, 2, 3]}').a[3]"#).eval()?;
    assert_eq!(n, 3);
    let shown: String = lua.load("return select(2, pcall(json.decode))").eval()?;
    assert_eq!(shown, "bad argument #1 to 'json.decode' (expected 1 argument)");

    // Through a `require` of the host's own, as scripts written for
    // lua-cjson load it:
    let require = lua.create_function(move |_, name: String| {
        match loaded.get::<Value>(name.as_str())? {
            Value::Nil => Err(Error::RuntimeError(format!("module '{name}' not found"))),
            module => Ok(module),
        }
    })?;
    lua.globals().set("require", require)?;
    let shown: String = lua
        .load(r#"local safe = require "json.safe" return select(2, safe.decode("[1,"))"#)
        .eval()?;
    assert_eq!(shown, "Expected value but found T_END at character 4");
    Ok(())
}
```

`open` makes the modules each time it is called: call it once a state and keep what it returns. Two calls make two sets that do not share `json.null`.

moonlet's own runner, `moonlet file.lua`, offers both modules to `require`, made at the first `require` of either.
