# Can I trust it?

This page says what moonlet promises about a script you did not write, what holds each promise up, and where one of them does not hold yet.

## No unsafe code

The engine and moonlet-json are `#![forbid(unsafe_code)]`: the compiler refuses any `unsafe` block in them. They have no dependencies, no build script and no C. What is left to trust below them is Rust's compiler and its standard library.

## What a script cannot do

| A script cannot | because |
|---|---|
| crash the program | no panic is reachable from a script or from source text. Deep recursion is a Lua error, "stack overflow", as Lua calls never use the Rust stack. Source nested too deeply is refused |
| take more memory than allowed | every object and its contents are counted, and so is compiled code. At the limit the script gets an error. [Working memory can go past it](#memory-past-the-limit) |
| run on without end | each call from the host has a limit of steps, which `pcall` cannot catch. The library functions and the collector charge their work to it. [One exception is known](#a-known-exception) |
| reach files, processes or the network | there is no `io`, no `require` and no `os.execute`. A script reaches what the program hands it |

A state starts with no limits; the program sets them. [Limits](../crates/moonlet/manual/03-limits.md) says how to choose them, and [Sandboxing](../crates/moonlet/manual/04-sandboxing.md) what to hand out.

A function the program writes for its scripts is outside these promises. If it panics, the panic goes to the program; if it blocks, no limit stops it.

## A known exception

Unwinding a very deep stack can hold the program up for seconds, and the step limit does not count that work. When an error or the step limit ends many nested calls at once, the engine goes through their frames, and in three cases the work grows with the square of the depth:

- deep calls that each hold a `<close>` variable open;
- errors caught again and again by `xpcall` on a deep stack;
- calls that fail again and again at the limit of 200,000 frames.

Measured on 2026-12-13, under Docker on Apple silicon:

| Case | The program waited |
|---|---|
| `<close>` variables, after the step limit had stopped the script | 5.6 s |
| `<close>` variables, with no memory limit | up to 7 minutes |
| `xpcall` on a stack 190,000 calls deep, a million steps | 12.6 s |
| calls failing at the frame limit, a million steps | 8.0 s |

A deep stack needs memory: 200,000 frames of a small function hold 24.6 MB (measured on 2026-12-14 on a 64-bit machine). So the memory limit also bounds how deep a script can go. Running the script as a [pausable call](../crates/moonlet/manual/06-pausing.md) does not help, as unwinding is not cut into slices.

## Memory past the limit

While the engine compiles source or a library function builds its result, part of the working memory is not counted, or is counted only when the work is done. A state can then hold more than its limit for that time. It is given back afterwards.

How far it goes depends on the size of the source or of the values. Measured on 2026-12-19, under Docker on Apple silicon, as the most held past the limit in tests that were run at many limits:

| Case | Past the limit |
|---|---|
| compiling 60,000 assignments with number constants | 10.7 MB |
| compiling long lists of string constants | 5.9 MB |
| `string.unpack`, `string.upper`, `string.format`, `table.sort` on large values | 1.0 to 2.0 MB |

Until this is mended, leave room for it: limit the size of the source a program accepts, and do not give a state the machine's last megabytes.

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
