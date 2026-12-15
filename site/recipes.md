# Recipes

Five things programs do with moonlet, each as a complete program that runs as a test. The chapters linked below each one explain it.

## Run a script you do not trust

Give the script a state of its own, only the libraries it needs, and two limits. Then every way it can end comes back as a value.

```rust
use moonlet::{Error, Lua, LuaOptions, StdLib, Value};

fn run(source: &str) -> moonlet::Result<String> {
    let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH, LuaOptions::new())?;
    lua.set_memory_limit(8 << 20)?; // bytes
    lua.set_step_limit(Some(1_000_000));
    lua.globals().set("print", Value::Nil)?; // it would write to our standard output

    Ok(match lua.load(source).set_name("=script").eval::<String>() {
        Ok(text) => text,
        Err(Error::StepLimit) => "stopped: too many steps".into(),
        Err(Error::MemoryError(_)) => "stopped: too much memory".into(),
        Err(e) => e.to_string(),
    })
}

fn main() -> moonlet::Result<()> {
    assert_eq!(run("return ('ab'):rep(2)")?, "abab");
    assert_eq!(run("while true do end")?, "stopped: too many steps");
    assert_eq!(run("return ('x'):rep(1 << 30)")?, "stopped: too much memory");
    assert_eq!(
        run("return x.y")?,
        "runtime error: script:1: attempt to index a nil value (global 'x')"
    );
    Ok(())
}
```

More: [Limits](../crates/moonlet/manual/03-limits.md) on choosing the numbers, [Sandboxing](../crates/moonlet/manual/04-sandboxing.md) on what a script can reach.

## Give scripts a Rust function

A closure becomes a Lua function. Its arguments arrive as the types it names, and it can keep state of the program's own. An error it returns with `error_with_position` names the script's line.

```rust
use moonlet::Lua;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let stock = Rc::new(RefCell::new(HashMap::from([("apple".to_owned(), 3i64)])));

    let shelf = stock.clone();
    let take = lua.create_function(move |lua, (item, n): (String, i64)| {
        let mut shelf = shelf.borrow_mut();
        match shelf.get_mut(&item) {
            Some(left) if n > 0 && *left >= n => {
                *left -= n;
                Ok(*left)
            }
            _ => Err(lua.error_with_position(format!("cannot take {n} of '{item}'"))),
        }
    })?;
    lua.globals().set("take", take)?;

    let (left, message): (i64, String) = lua
        .load("return take('apple', 2), select(2, pcall(function() take('pear', 1) end))")
        .set_name("=shop")
        .eval()?;
    assert_eq!(left, 1);
    assert_eq!(message, "shop:1: cannot take 1 of 'pear'");
    assert_eq!(stock.borrow()["apple"], 1);
    Ok(())
}
```

More: [Values](../crates/moonlet/manual/02-values.md) on what converts to what, [Errors](../crates/moonlet/manual/05-errors.md), and [Writing a library](../crates/moonlet/manual/07-libraries.md) on charging a function's work against the limits.

## Call a script's handler from Rust

Run the script once; it defines its handlers. Then fetch one by name and call it as often as needed. A handler the script does not define is `None`.

```rust
use moonlet::{Function, Lua};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    lua.load(
        "local seen = 0
         function on_message(message)
             seen = seen + 1
             return message.text:upper(), seen
         end",
    )
    .set_name("=handlers")
    .exec()?;

    let on_message: Option<Function> = lua.globals().get("on_message")?;
    let on_message = on_message.expect("defined above");
    for (text, count) in [("hello", 1), ("bye", 2)] {
        let message = lua.create_table_from([("text", text), ("from", "a user")])?;
        let (shout, seen): (String, i64) = on_message.call(message)?;
        assert_eq!((shout, seen), (text.to_uppercase(), count));
    }

    let on_close: Option<Function> = lua.globals().get("on_close")?;
    assert!(on_close.is_none());
    Ok(())
}
```

More: [Getting started](../crates/moonlet/manual/01-getting-started.md), and [Limits](../crates/moonlet/manual/03-limits.md): the step limit holds for each call.

## Run many scripts in turns

Start each call, then give each a slice of steps in turn. A long script then holds up the others for one slice at a time, on one thread.

```rust
use moonlet::{Call, Function, Lua, Poll};
use std::collections::VecDeque;

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let sum: Function = lua
        .load("return function(n) local s = 0 for i = 1, n do s = s + i end return s end")
        .eval()?;

    let mut waiting: VecDeque<(i64, Call)> = VecDeque::new();
    for n in [300_000, 10, 50_000] {
        waiting.push_back((n, sum.start(n)?));
    }

    let mut ended = Vec::new();
    while let Some((n, mut call)) = waiting.pop_front() {
        match call.resume((), Some(10_000)) {
            Ok(Poll::Done(results)) => ended.push((n, results[0].as_integer())),
            Ok(Poll::Paused | Poll::Yielded(_)) => waiting.push_back((n, call)),
            Err(e) => eprintln!("the call with {n} failed: {e}"), // the others go on
        }
    }
    let sums = [(10, Some(55)), (50_000, Some(1_250_025_000)), (300_000, Some(45_000_150_000))];
    assert_eq!(ended, sums); // the shortest first
    Ok(())
}
```

More: [Pausing](../crates/moonlet/manual/06-pausing.md), also on calls that wait for the host and on a limit in time.

## Give scripts JSON

JSON is a crate of its own, moonlet-json, with lua-cjson's interface. `json` raises its errors, and `json.safe` returns `nil` and the message.

```rust
use moonlet::{Function, Lua};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let modules = moonlet_json::open(&lua)?;
    lua.globals().set("json", modules.json)?;
    lua.globals().set("json_safe", modules.safe)?;

    let reply: Function = lua
        .load(
            r#"return function(body)
                   local request, err = json_safe.decode(body)
                   if not request then return json.encode({error = err}) end
                   return json.encode({sum = request.a + request.b})
               end"#,
        )
        .eval()?;
    assert_eq!(reply.call::<String>(r#"{"a": 2, "b": 3}"#)?, r#"{"sum":5}"#);
    assert_eq!(
        reply.call::<String>("[1,")?,
        r#"{"error":"Expected value but found T_END at character 4"}"#
    );
    Ok(())
}
```

More: [moonlet-json's manual](../crates/moonlet-json/manual/README.md), from adding the crate to its settings.
