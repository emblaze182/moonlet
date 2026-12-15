# The moonlet manual

This manual is for Rust programs that embed moonlet: how to run scripts, give them functions, keep them within limits, and write libraries for them.

The Lua language itself is described by the [Lua 5.4 Reference Manual](https://www.lua.org/manual/5.4/). This manual covers only where moonlet adds to it, leaves something out or differs. For every public item of the API, see the [API documentation](https://emblaze182.github.io/moonlet/api/moonlet/) (`cargo doc --open` in a project that uses moonlet).

1. [Getting started](01-getting-started.md): a state, a script, a host function.
2. [Values](02-values.md): what passes between Rust and Lua, and how it converts.
3. [Limits](03-limits.md): memory, steps and depth, and how to choose them.
4. [Sandboxing](04-sandboxing.md): what a script can reach, and how to narrow it.
5. [Errors](05-errors.md): what the host gets, and what scripts see.
6. [Pausing](06-pausing.md): calls that run in slices or wait for the host, and coroutines.
7. [Writing a library](07-libraries.md): host functions held to the same limits as the engine's own.
8. [For script authors](08-scripts.md): what a script finds in moonlet.

Every Rust example in these chapters runs as a test with moonlet's own tests, so it shows what moonlet does.
