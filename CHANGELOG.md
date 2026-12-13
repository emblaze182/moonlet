# Changelog

moonlet follows semantic versioning. Until 1.0, a new minor version (0.2, 0.3, ...) may change the API, and a new patch version does not.

## Unreleased

- **Changed:** a raw store into a table's array part (`rawset`, the libraries' own stores) takes a short path of its own, and `table.insert` and `table.remove` store through the interpreter's own fast path. Appending with `table.insert` is 19% faster, inserting at the front 21%, removing at the end 7% (on Apple silicon, appending 15% and removing at the end 21% in cycles), and `rawset` into a list 7%. A store that misses the array part, a field or an integer key in the hash part, costs about 1% more; `table.insert` into a list that also has fields 2.5%, `table.remove` on an empty list 3.7%.
- **Changed:** `table.insert`, `remove`, `move`, `concat` and `unpack` are written in Rust for every table, metamethods included. A new state compiles Lua code only for `sort` now: it takes 46 KB where it took 54 KB, and starts with 650 allocations fewer. Through `__index`, `__newindex` and `__len` they call the metamethods in C Lua's order, with C Lua's messages, and a traceback shows each as one C frame. Library functions that call back into Lua (these, `pcall`, `gsub`, `ipairs`, `math.max` and `min`, `print`, `string.format`, `load`) no longer allocate for each call they make, and hand each call to the VM's own call path: `gsub` is 8% faster, `pcall` 7%, a function made by `coroutine.wrap` 4%, `concat` 2%.
- **Fixed:** out of memory, `table.insert`, `remove` and `move` could be run again from the start after a collection and move elements twice: the call succeeded and the table was wrong. A store that fails now collects and tries once more, and a function that has changed its table is not run again.
- **Fixed:** an error a library function raised after a callback returned lost the position of its caller, and the name the caller used for it: `'__tostring' must return a string` from `print`, `tostring` and `string.format`, `gsub`'s invalid replacement value, a bad argument of `string.format` after a `__tostring`.
- **Fixed:** on tables with metamethods, `concat` took the length only when it needed it, where C Lua takes it first; `remove` at `#t + 1` did not set that element to nil; `concat`'s message gave the `__name` where C Lua says "table"; `insert` at the largest integer moved an element; a `__len` that is not a function added "(metamethod 'len')" to its message. `ipairs` and `gsub` through `__index` gave positions C Lua does not give, and charged no steps for long `__index` chains.
- **Fixed:** moonlet did not build for 32-bit targets, such as armv7: two checks of internal sizes assumed 64-bit pointers. CI now builds it for armv7 and runs the tests there under emulation (`./run armv7`).
- **Changed:** a function its caller gives no name, called through `pcall` say, is named as C Lua names it: where it is found among the loaded modules, in a bad argument's message and in a traceback. Host functions were `'?'` and are now named as the engine's own: `'json.decode'`. A library function moved or copied elsewhere is named where it now is, and a host function's error shows its frame in a traceback. The search runs only when such a message is made, and its work counts against the step limit.
- **Added:** `Lua::loaded()`, the table of loaded modules, C Lua's `package.loaded`. A host puts its modules there to have their functions named; moonlet's runner gives it to scripts as `package.loaded`.
- **Changed:** floats are written with one exact conversion instead of two and a few temporary strings: `tostring` of floats is a third faster, and so are `%g` and `%e` in `string.format`.
- **Added:** `moonlet-json`, a crate beside the engine with lua-cjson's interface, so scripts written for lua-cjson run by changing the name they load. `moonlet_json::open` makes `json` and `json.safe`, which share `json.null`; the runner offers both to `require`. It decodes and encodes with lua-cjson's defaults and messages, telling arrays from objects as lua-cjson does, `__len` proxies and the array markers included; `new()` makes a module with settings of its own, and every one of lua-cjson's settings is there with its defaults and errors, `encode_indent`, `encode_sort_keys` and `decode_allow_comment` included. No recursion on the Rust stack, every decoded table made at its exact size, and the step and memory limits hold. Against lua-cjson in instructions: decoding 1.20 times, encoding 0.54 to 1.26 times, and small documents 1.55 times to decode and 1.72 to encode, most of the difference the cost of a call into the host. Its README and manual (`crates/moonlet-json/manual`) show how to give it to scripts, what scripts see, every difference from lua-cjson, its limits and its settings; their Rust examples run as tests.
- **Changed:** `math.min` and `math.max` are written in Rust for every kind of argument; a new state no longer compiles Lua code for them, so it starts with 144 allocations fewer. Debugging sees them as C Lua's: no upvalue, a name for their frame inside an `__lt`, and no extra frame in a traceback.
- **Changed:** a string of up to 18 bytes lives in its own slot, without a separate block, and the intern table chains through the slots: 100,000 short strings take 6.2 MB, 11.7 before (C Lua: 7.1), and a new state 55 KB, 66 before. String work is faster (`tostring` 9%, `gsub` 3%, building strings up to 23%); calling library functions with short strings and `..` are 2 to 3% slower. A host `String` keeps up to 7 bytes in itself and shares longer ones; reading one of 8 to 18 bytes now copies it.
- **Changed:** a table's hash part keeps colliding keys in chains through its own free nodes, so it holds fewer and smaller nodes: 100,000 records of three fields take 22.1 MB, 35.3 before (C Lua: 16.4). Method calls are 8% faster, building and filling tables about 4%; `sort` is 0.2% slower on Linux and up to 2% on the Mac.
- **Fixed:** an error message named a string constant that decided an `and` or `or` expression: `("x" or 1) >> 1` reported "(constant 'x')", where C Lua names no operand. A constant that passes the expression on, as in `(nil or "x")`, keeps the name of what it passes on, as before.
- **Changed:** moonlet needs Rust 1.95 or later; it needed 1.85.
- **Changed:** `#t` on a table with holes answers C Lua's border more often. Its two constant cases, a sequence grown by one and one removal at its end, are answered without a call. Past them it searches over the array part's allocated size, as C Lua searches over its own. On random sequences of changes, a fifth fewer answers differ from C Lua's. Any border is right by the manual. Where the answers still differ, C Lua's depends on how it sized its array part and on the table's earlier reads.
- **Changed:** compiled code keeps half the memory it did. Each function's vectors are exact, the names of its locals, upvalues and operands are kept once per chunk in one table, and its lines take a byte per instruction, the change from the line before. A 200 KB script's compiled code takes 733 KB where it took 1.4 MB, and compiling it peaks at 1.2 MB where it took 2.2 MB. Compiling runs 4% faster.
- **Fixed:** the functions a chunk defines were counted against the memory limit only while the chunk's main function lived: a module's functions, kept after its main function was collected, were not. Each function and each chunk is now counted on its own, so a fresh state counts about 9 KB it used all along.
- **Changed:** a coroutine that waits keeps only the stack it uses: each collection takes back the rest, as C Lua's does, and it grows again when the coroutine runs. 1,000 waiting coroutines take 641 KB, where they took 5.5 MB. A new coroutine starts small and grows once, and its results reach its resumer without a copy in between.
- **Fixed:** the state each coroutine keeps (about 250 bytes) was not counted against the memory limit.
- **Changed:** a run of `..` is one concatenation, as in C Lua: no string is made for each step, and an error in it is reported at the line of its last `..`, as C Lua reports it.
- **Changed:** scripts compile in one pass, from the tokens straight to code, as C Lua does; the syntax tree is gone. Compiling a 200 KB script peaks at 2.2 MB, where it took 7.6 MB, and syntax errors are found in C Lua's order, with C Lua's messages. The memory a compile uses is counted against the memory limit as it grows; before, only the finished code was counted.
- **Fixed:** a closure made in a `repeat` loop's condition that captured a local of the loop's body shared it across the iterations: each such closure saw the last iteration's value, where C Lua gives each its own.
- **Fixed:** `table.concat` on an empty range from one end of the integers to the other overflowed.
- **Added:** what a library outside the engine needs to be held to the same limits as the engine's own:
  - `Lua::charge_steps`, which charges a host function's work against the step limit; past it the script stops, and `pcall` cannot catch it;
  - `Buffer` (`Lua::create_buffer`), bytes counted against the memory limit while the host builds them, a step charged for each KB;
  - `Lua::error_with_position`, an error with the position of the Lua code that called the host function, as a library function raises it;
  - `Table::metatable` and `Table::set_metatable`, raw;
  - `PartialEq` for `Table`, `Function` and `Thread`: equal when they hold the same object;
  - the public module `number`, with `format_g`, C's `%.<precision>g` as `string.format` writes it.
- **Added:** a [manual](crates/moonlet/manual/README.md) for programs that embed moonlet: getting started, values, limits, sandboxing, errors, pausing, writing a library, and a chapter for script authors. Its examples run as doctests.
- **Fixed:** a multiple assignment that assigns an upvalue and, before it, a field of it named by a constant (`b, a.x, a = a, 10, 20` in a closure, or `x, _ENV = 1, t`) set the field in the upvalue's new value.
- **Fixed:** `collectgarbage("step", n)` charged the step limit for the `n` KB it named, not for the work it did, which grows with `setstepmul` and with the free slots a sweep visits: a loop of such steps could make each step of the limit cost a hundred times what one normally does. It now pays for its work as the collector's automatic steps do, and a large `n`, which does at most the rest of the cycle, no longer costs `n` steps.
- **Fixed:** walking a deep stack was charged as if it were shallow: `debug.traceback` looks at every frame, and `error` with a level and `debug.getinfo`, `getlocal` and `setlocal` with a level look at the frames down to it, but each cost a call. A loop of tracebacks 100,000 frames down held the CPU for a minute within two million steps. A walk now pays a step for every 16 frames it looks at; short ones cost what they did. `debug.getinfo` with a level no longer looks at the frames below it.
- **Fixed:** compiling did not collect garbage before it gave up for memory: `Lua::load`, and a script's `load` that reads its chunk through a function, failed with "not enough memory" where one collection would have made room. Compiling now collects and tries again once, as every other allocation does; under a step limit the collection is paid for as `collectgarbage()` is.
- **Fixed:** `os.date` and `os.time` gave dates whose year, less 1900, does not fit a C `int`; they refuse them now, as C Lua does.
- **Tests:** two more files of the official suite, attrib.lua and files.lua, run with what moonlet leaves out set aside, and pass.

## 0.1.0 (2026-12-06)

The first release.

- **The language:** all of Lua 5.4, with C Lua's error messages: integers and floats as the manual gives them, tables, closures, varargs, `goto`, metatables and every metamethod, `pcall`/`xpcall`/`error`, to-be-closed variables and coroutines. Lua calls never use the Rust stack.
- **The libraries:** base, `string` (patterns, `format`, `pack`), `table`, `math` (C Lua's xoshiro256**), `utf8` and `coroutine`. The host may also load `debug` (C Lua's, but the interactive `debug.debug`) and the harmless part of `os` (`time`, `clock`, `date`, `difftime`); both are off by default.
- **The collector:** incremental, with steps under a millisecond and millions of live objects. It has weak tables with ephemerons, finalizers (`__gc`, and `Lua::close`), and an exact count of memory.
- **The embedding API**, shaped like mlua's:
  - states with chosen libraries;
  - globals;
  - host functions with typed arguments;
  - byte strings;
  - tables walked and built from the host;
  - chunks with their own environment;
  - calls with tuples;
  - coroutines driven by the host.
- **Limits a script cannot escape:** steps per call from the host (`pcall` cannot catch it), memory counted exactly, stack depth and nested host calls. No panic is reachable from a script or from source bytes.
- **Pausable calls:** `Function::start` and `Call::resume` run a slice of steps at a time, and a script can wait for the host without a thread.
- **Checked against C Lua 5.4.7:**
  - 24 of the 32 official test files pass; the others need `io`, binary chunks or the module system;
  - differential tests compare output byte for byte, and generated programs are compared too;
  - four fuzz targets of its own, in safe Rust.
- **Speed:** from 0.66× to about 1.3× of C Lua's time on the core benchmarks, and up to about 2.7× on the slowest of the others. The speed work goes on.

Not built, by design: `require` of files, `io`, binary chunks (`string.dump`), the C API and userdata.
