# Can I trust it?

This page says what moonlet promises about a script you did not write, what holds each promise up, and where one of them does not hold yet.

## No unsafe code

The engine and moonlet-json are `#![forbid(unsafe_code)]`: the compiler refuses any `unsafe` block in them. They have no dependencies, no build script and no C. What is left to trust below them is Rust's compiler and its standard library.

## What a script cannot do

| A script cannot | because |
|---|---|
| crash the program | no panic is reachable from a script or from source text. Deep recursion is a Lua error, "stack overflow", as Lua calls never use the Rust stack. Source nested too deeply is refused |
| take more memory than allowed | every object and its contents are counted, and so are compiled code and what the compiler and the library work with. At the limit the script gets an error |
| run on without end | each call from the host has a limit of steps, which `pcall` cannot catch. The library functions and the collector charge their work to it. |
| reach files, processes or the network | there is no `io`, no `require` and no `os.execute`. A script reaches what the program hands it |

A state starts with no limits; the program sets them. [Limits](../crates/moonlet/manual/03-limits.md) says how to choose them, and [Sandboxing](../crates/moonlet/manual/04-sandboxing.md) what to hand out.

A function the program writes for its scripts is outside these promises. If it panics, the panic goes to the program; if it blocks, no limit stops it.

## Unwinding a deep stack

When an error ends many calls at once, the engine removes their frames and closes their open variables. Each call paid for its frame when it was made. A `__close` function spends steps like any other Lua code. Once the step limit stops the script, the engine removes the frames without running any more Lua code.

Counted on 2026-12-21 under Docker, excluding the instructions that built the stack. Each frame held one `<close>` variable.

| How the calls ended | 4,000 frames | 16,000 frames |
|---|---:|---:|
| An error caught by `pcall` | 3.0 million | 12.1 million |
| Each `__close` raised another error | 20.3 million | 79.1 million |
| The same with an `xpcall` handler for each error | 32.1 million | 127.8 million |
| `coroutine.close` on a suspended coroutine | 3.2 million | 12.6 million |

Catching an error just above a deep stack costs little. With 1,000 calls below it, `xpcall` took 4,081 instructions per error. With 50,000 it took 4,110.

A deep stack needs memory. On a 64-bit machine, 200,000 frames of a small function held 24.6 MB on 2026-12-14 and again on 2026-12-21. The memory limit therefore bounds the depth. A [pausable call](../crates/moonlet/manual/06-pausing.md) can still spend part of its last slice removing many frames at once.

## The results are C Lua's

**The official test suite** of Lua 5.4.7 runs against moonlet as it ships (its command-line runner loads every library, as `lua` does): 24 of its 32 files pass. These are the other eight:

| File | Why it does not pass | The rest of it |
|---|---|---|
| `attrib.lua` | `require` and `package` | passes |
| `calls.lua` | `string.dump` and binary chunks | passes |
| `db.lua` | binary chunks, userdata | passes |
| `errors.lua` | `io`'s files, light userdata, `string.dump` | passes |
| `files.lua` | `io`, `os.getenv` | passes |
| `locals.lua` | who calls a `__close` run by an error ([a known difference](compatibility.md#where-it-differs-from-c-lua)) | passes |
| `main.lua` | it tests the `lua` program itself, through `os.execute` | not run |
| `verybig.lua` | it writes a program to a file, `os.tmpname` | not run |

"The rest" means the file run again with only those lines set aside. Which lines, and why, is kept [in the repository](https://github.com/emblaze182/moonlet/tree/main/tests/suite-parts).

**Differential tests** run the same script with moonlet and with C Lua 5.4.7, and compare the output byte for byte. Some scripts are written by hand, one for each area of the language. Others are generated: every check runs 300 programs made from a grammar of Lua, and 3,000 JSON texts compared with lua-cjson. [The differences we know of](compatibility.md#where-it-differs-from-c-lua) are few and listed.

## Fuzzing

A fuzzer written for moonlet, itself in safe Rust, looks for inputs that break a promise. It follows which parts of the engine each input reaches, and keeps the inputs that reach a new one.

| Target | What it feeds |
|---|---|
| `parse` | any bytes, as source text |
| `run` | scripts, under a memory and a step limit |
| `api` | calls to the embedding API, in any order |
| `json` | JSON texts, and values to write as JSON |
| `pause` | scripts cut into slices of a few steps, which must print what they print in one piece |

A panic counts as a finding, and so do memory over the limit, a run of more than three seconds, and a paused script that behaves differently. A script that was found slow is kept [as a test](https://github.com/emblaze182/moonlet/tree/main/tests/fuzz) once the cause is fixed: each check runs these again, and fails if one takes more than three seconds.

## Who wrote it, and who checked it

The code in this repository was written by two AI models, Claude, made by Anthropic, and ChatGPT, made by OpenAI, at the direction of a private individual. Nobody outside the project has audited it. Everything on this page can be run from the repository:

| Command | What it checks |
|---|---|
| `./run check` | formatting, lints, licences and known vulnerabilities of dependencies, all tests, the official suite, the comparisons with C Lua and lua-cjson, the kept slow scripts |
| `./run armv7` | the tests, built for 32-bit ARM |
| `./run fuzz <target> <seconds>` | one fuzz target |

The first two run on every push ([results](https://github.com/emblaze182/moonlet/actions)).
