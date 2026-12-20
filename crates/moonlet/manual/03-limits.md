# Limits

A script you did not write may loop, allocate or recurse without end. moonlet stops all three by itself: none of them can crash the program that runs it, take more memory than you allow, or run on without end. No panic is reachable from a script or from source text. Two cases are not mended yet: [unwinding a deep stack](#unwinding-a-deep-stack) can hold the program up after a limit was reached, and [working memory](#memory) can pass the memory limit for a time.

```rust
use moonlet::{Error, Lua};

fn main() -> moonlet::Result<()> {
    let lua = Lua::new();
    lua.set_memory_limit(4 << 20)?;
    lua.set_step_limit(Some(100_000));

    // A loop without end: stopped, and pcall cannot catch it.
    let e = lua.load("pcall(function() while true do end end)").exec().unwrap_err();
    assert!(matches!(e, Error::StepLimit));

    // Too much memory: an error the script may catch.
    let (ok, e): (bool, String) = lua.load("return pcall(string.rep, 'x', 1 << 30)").eval()?;
    assert_eq!((ok, e.as_str()), (false, "not enough memory"));

    // Recursion without end: an error too, once the memory limit
    // leaves room for 200,000 frames.
    lua.set_step_limit(None);
    lua.set_memory_limit(64 << 20)?;
    let (ok, e): (bool, String) = lua
        .load("return pcall(function() local function f() return 1 + f() end return f() end)")
        .set_name("=deep")
        .eval()?;
    assert!(!ok && e.ends_with("stack overflow"));

    // The state goes on.
    assert_eq!(lua.load("return 1 + 1").eval::<i64>()?, 2);
    Ok(())
}
```

## Memory

`set_memory_limit(bytes)` bounds what the state holds, counted as below; 0 means no limit. It returns the limit before. `used_memory()` says what the state holds now.

- **What is counted:** every object, what it owns (a string's bytes, a table's parts, a coroutine's stack), the handles the host keeps, the collector's own lists, and the host's buffers ([Writing a library](07-libraries.md)). Compiled code counts too, so source whose code needs more than the limit leaves is a memory error.
- **What freeing gives back:** when the collector frees an object, what the object owned is given back. Its slot, a few dozen bytes, is kept for the next object and still counts. So a state that once held a million tables keeps a million slots. A script's `collectgarbage("count")` shows what is in use, the host's handles and buffers included; `used_memory()` shows the kept slots as well.
- **What is never counted:** Rust memory that a host function or a captured value points to ([Writing a library](07-libraries.md)), and the source while `Lua::load` holds it.
- **What is not counted yet:** part of the working memory of the compiler and of some library functions (`string.format`, `string.unpack` and `table.sort` among them), or it is counted only when their work is done. Compiling a long list of constants went 11 MB past the limit, library functions on large values up to 2 MB (measured on 2026-12-19). It is given back when the work is done. So limit the size of the source you accept, and do not give a state the machine's last megabytes.
- **Reaching the limit** is the error "not enough memory". Before an allocation fails, moonlet collects garbage and tries again, compiling and the host's own operations included. Under a step limit the collection is paid for in steps; if too few are left, the operation fails. A handle to an object is refused in the same way, so a function whose result finds no room has run, though its call fails. A script may catch the error with `pcall`, and the state goes on.

## Steps

`set_step_limit(Some(n))` bounds the work of each call from the host; `None` means no limit. A call from the host is each of these:
- `exec`, `eval` and `call` of a chunk;
- `Function::call`;
- `Thread::resume` and `Call::resume`;
- `Lua::close`.

The calls a host function makes back into Lua are part of the call that runs it, not new ones.

A step is what one instruction of a script costs. Scripts are charged at loops' backward jumps, calls and returns, so straight-line code costs nothing to check. Library functions are charged for their work:
- a step per KB they build;
- a step per 64 bytes they parse or read through;
- a step per 16 stack frames they look at.

The collector is charged for its own work, including when a script asks for it with `collectgarbage`.

- **Running out** ends the call with `Error::StepLimit`. `pcall` in the script cannot catch it.
- **After it**, the state stays usable, and the next call has the whole limit again.
- **A pausable call** runs in slices of steps besides the limit ([Pausing](06-pausing.md)).
- **A host function's own work** counts only if the function charges it ([Writing a library](07-libraries.md)). A host function that blocks or loops is outside the limit.

Steps are not time. To learn what a limit means on your machine, measure your own scripts. On the machine moonlet is developed on, two million steps of plain Lua took 10 to 60 ms. Arithmetic and calls are at the low end of that range; building tables and strings is at the high end. A wall-clock limit can be built on pausable calls ([Pausing](06-pausing.md)).

## Depth

| What | Limit | Error |
|---|---|---|
| Lua calls | 200,000 frames, and a million stack slots | "stack overflow" |
| Calls through the host (Lua calls the host, which calls Lua, and so on) | 200 | "C stack overflow" |
| Nesting in source text | 200 levels | "C stack overflow", when compiling |
| `__call` chains | 2,000 | an error |

Lua calls do not use the Rust stack, so deep recursion and coroutines are safe at any depth the limits allow. All these errors are ordinary errors that `pcall` can catch.

Deep recursion takes memory: 200,000 frames of a small function hold 24.6 MB (measured on 2026-12-14 on a 64-bit machine). Under a smaller memory limit, recursion without end stops with "not enough memory" before it reaches the frame limit.

## Unwinding a deep stack

When an error or the step limit ends many nested calls at once, moonlet goes through their frames. In three cases this takes seconds on a very deep stack, as the work grows with the square of the depth, and the step limit does not count it:

- deep calls that each hold a `<close>` variable open;
- errors caught again and again by `xpcall` on a deep stack;
- calls that fail again and again at the limit of 200,000 frames.

Measured on 2026-12-13, under Docker on Apple silicon: the first held the program up for 5.6 s after the step limit had stopped the script, and for up to 7 minutes with no memory limit; the second for 12.6 s and the third for 8.0 s, each within a million steps. The memory limit bounds how deep a script can go, so always set one.

## Choosing limits

- **Memory:** what the largest legitimate script needs at its peak, plus the state itself (a new one holds 41 KB), plus a margin. A limit too low fails scripts at random points. Each state has its own limit.
- **Steps:** set the limit per call from the slowest legitimate call, measured, times a margin. A call that ends with `Error::StepLimit` did not finish: whatever the script was doing is left half done, as after any error.
- **Per state:** states do not share limits. A program that runs many scripts sets limits on each state.
