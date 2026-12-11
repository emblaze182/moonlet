# moonlet-json

JSON for [moonlet](../../README.md)'s scripts, with the interface of [lua-cjson](https://github.com/openresty/lua-cjson) (the maintained line, 2.1.0.20): its functions, defaults and error messages. A script written for lua-cjson runs by changing the name it loads, `json` for `cjson` and `json.safe` for `cjson.safe`.

```rust
fn main() -> moonlet::Result<()> {
    let lua = moonlet::Lua::new();
    let modules = moonlet_json::open(&lua)?;
    lua.globals().set("json", modules.json)?;
    let n: i64 = lua.load(r#"return json.decode('{"a": [1, 2, 3]}').a[3]"#).eval()?;
    assert_eq!(n, 3);
    Ok(())
}
```

- **A crate of its own:** the engine does not depend on it, and a program that wants JSON builds it in.
- **Safe Rust,** with no dependency but moonlet.
- **Held to the state's limits** as the engine's own libraries are: steps, memory, and depth, with no recursion on the host's stack.
- **Both ways of failing:** `json` raises its errors as `cjson` does; `json.safe` returns `nil` and the message, as `cjson.safe` does.

The [manual](manual/README.md) shows how to add it and give it to scripts, what scripts see, every difference from lua-cjson, and how it keeps to the limits.

Compared with lua-cjson in every check: the comparison scripts in `tests/json` and texts generated at random (`./run jsondiff`), run by C Lua with lua-cjson and by moonlet with moonlet-json, outputs equal byte for byte.

MIT, as moonlet.
