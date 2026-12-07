# Pausing

A call from the host normally runs to its end. A pausable call can stop partway and go on later, in two ways:
- **in slices:** it runs a given number of steps, pauses, and the host resumes it when it likes;
- **waiting:** the script yields to the host to wait for something (an event, a reply) and gets the answer as the yield's result.

Neither needs a thread: the call's state is kept in the Lua state between resumes.

## A pausable call

`Function::start` makes a `Call`; nothing runs until the first `resume`. Each `resume` returns a `Poll`:

| `Poll` | Meaning |
|---|---|
| `Done(values)` | the function returned; the call is over |
| `Yielded(values)` | the script yields these values and waits; the next `resume`'s values are what the yield returns |
| `Paused` | the slice of steps is used up; the next `resume` goes on |

```rust
use moonlet::{Function, Lua, Poll};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    lua.globals().set("ask", lua.yield_function()?)?;
    let handler: Function = lua
        .load(
            "return function(name)
                 local n = 0
                 for i = 1, 100000 do n = n + 1 end
                 local answer = ask('lookup', name)
                 return answer .. ' after ' .. n
             end",
        )
        .eval()?;

    let mut call = handler.start("moon")?;
    let mut slices = 0;
    let mut answer = None;
    loop {
        match call.resume(answer.take(), Some(10_000))? {
            Poll::Paused => slices += 1,
            Poll::Yielded(asked) => {
                // The host would look up asked[1] here, maybe over many slices
                // of other work, then pass the answer to the next resume.
                assert_eq!(asked.len(), 2);
                answer = Some("found");
            }
            Poll::Done(results) => {
                assert_eq!(results[0].as_str(), Some("found after 100000"));
                break;
            }
        }
    }
    assert!(slices > 10);
    Ok(())
}
```

- **The first `resume`** passes the arguments given to `start`; its own values are ignored.
- **`Lua::yield_function`** is a function the script calls to yield. `coroutine.yield` yields to the host the same way, when the call's own code calls it and not a coroutine within it.
- **A yield from inside `pcall`** works as in Lua 5.4; the `pcall` goes on after the resume.
- **No slice:** `resume(values, None)` runs until the call yields or ends.
- **Errors:** an error ends the call: `resume` returns it, its to-be-closed variables are closed, and `is_done` is true.

## Slices and the step limit

Each `resume` is a call from the host: the step limit and the memory limit apply to it as to any call.

- **A slice smaller than the limit** pauses the call when it is used up.
- **A slice as large as the limit, or larger,** ends the call with `Error::StepLimit` instead, as the limit would.
- **The limit is for each resume, not for the whole call.** A host that wants to bound the whole call counts its slices.
- **Where a pause comes:** only between two instructions of the call's own code. If a slice runs out inside a host function's callback, or in a coroutine the script resumed, that runs on until it returns or yields, and the call pauses there. The step limit still applies to it.

A wall-clock limit can be built on slices:

```rust
use moonlet::{Error, Function, Lua, Poll};
use std::time::{Duration, Instant};

fn run_for(f: &Function, budget: Duration) -> moonlet::Result<Option<i64>> {
    let started = Instant::now();
    let mut call = f.start(())?;
    loop {
        match call.resume((), Some(10_000))? {
            Poll::Done(results) => return Ok(results[0].as_integer()),
            Poll::Paused if started.elapsed() < budget => continue,
            Poll::Paused => return Ok(None), // dropped: out of time
            Poll::Yielded(_) => return Err(Error::runtime("unexpected yield")),
        }
    }
}

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let quick: Function = lua.load("return function() return 6 * 7 end").eval()?;
    let endless: Function = lua.load("return function() while true do end end").eval()?;
    assert_eq!(run_for(&quick, Duration::from_millis(50))?, Some(42));
    assert_eq!(run_for(&endless, Duration::from_millis(50))?, None);
    Ok(())
}
```

## What cannot yield

- **A Lua function called by a host function cannot yield:** the yield fails with "attempt to yield across a C-call boundary", as in C Lua. A host function that must wait for something returns, and lets the script wait with the yield function.
- **The yield function outside a pausable call or coroutine** fails with "attempt to yield from outside a coroutine".

## Dropping a call

Dropping an unfinished `Call` abandons it. Its to-be-closed variables are not closed, as in Lua for a coroutine that is never resumed again. The collector frees what the call held. A script that must clean up should not rely on its `<close>` variables for a call the host may drop.

Pausable calls are as cheap as coroutines. A state can hold many paused calls at once, each with its own slices, and resume them in any order.

## Coroutines from the host

A coroutine the script makes, or the host makes with `Lua::create_thread`, can be driven from the host as in mlua:

```rust
use moonlet::{Function, Lua, Thread, ThreadStatus};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    let counter: Function = lua
        .load("return function(step) local n = 0 while true do n = n + step step = coroutine.yield(n) end end")
        .eval()?;
    let co: Thread = lua.create_thread(counter)?;
    assert_eq!(co.resume::<i64>(1)?, 1);
    assert_eq!(co.resume::<i64>(10)?, 11);
    assert_eq!(co.status(), ThreadStatus::Resumable);
    Ok(())
}
```

`Thread::resume` returns what the coroutine yields or, at its end, returns. An error in the coroutine comes back as `Err`, and the coroutine is dead then. Each `resume` is a call from the host with the limits of one, but it cannot run in slices: a call that must pause is a `Call`.
