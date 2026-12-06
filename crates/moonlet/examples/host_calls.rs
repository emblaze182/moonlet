//! How long one call of a script's handler from the host takes. For
//! comparison, C Lua through mlua, measured on another machine: 84 ns for
//! a handler with four arguments, 258 ns for a handler that compares a
//! string and calls one host function.
//!
//! Run with `cargo run --release --example host_calls`.

use moonlet::{Function, Lua, LuaOptions, StdLib};
use std::time::Instant;

/// The best of several rounds of `n` calls, in nanoseconds per call.
fn measure(n: u32, mut f: impl FnMut()) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..7 {
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        best = best.min(start.elapsed().as_nanos() as f64 / f64::from(n));
    }
    best
}

fn main() -> moonlet::Result<()> {
    let lua = Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::MATH,
        LuaOptions::new(),
    )?;
    lua.set_memory_limit(64 << 20)?;
    lua.set_step_limit(Some(1_000_000));
    let calls = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let counter = calls.clone();
    let send = lua.create_function(move |_, (_to, _text): (i64, moonlet::String)| {
        counter.set(counter.get() + 1);
        Ok(())
    })?;
    lua.globals().set("send", send)?;
    lua.load(
        r#"
        function four(call, leg, text, number) end
        function route(call, leg, text, number)
          if text == "ping" then send(leg, text) end
        end
        function count(call, leg, text, number) total = (total or 0) + number end
        "#,
    )
    .set_name("handlers.lua")
    .exec()?;
    let four: Function = lua.globals().get("four")?;
    let route: Function = lua.globals().get("route")?;
    let count: Function = lua.globals().get("count")?;
    let text = lua.create_string("ping")?;

    let n = 200_000;
    let a = measure(n, || {
        four.call::<()>((1i64, 2i64, text.clone(), 3i64)).unwrap();
    });
    let b = measure(n, || {
        route.call::<()>((1i64, 2i64, text.clone(), 3i64)).unwrap();
    });
    let c = measure(n, || {
        count.call::<()>((1i64, 2i64, text.clone(), 3i64)).unwrap();
    });
    println!("handler with four arguments:            {a:6.0} ns  (C Lua via mlua: 84 ns)");
    println!("compares a string, calls a host function: {b:4.0} ns  (C Lua via mlua: 258 ns)");
    println!("updates a global:                        {c:6.0} ns");
    assert!(calls.get() > 0);
    Ok(())
}
