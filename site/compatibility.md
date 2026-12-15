# Will my scripts run?

moonlet runs Lua 5.4 as its [reference manual](https://www.lua.org/manual/5.4/) defines it. A script that uses the language and the libraries below runs unchanged. One that opens files or loads modules needs functions for that from the program it runs in.

## The language

All of it: the grammar with C Lua's error messages, integers and floats as the manual gives them, tables, closures, varargs, `goto`, metatables and every metamethod, `pcall`, `xpcall` and `error`, to-be-closed variables, and coroutines.

## The libraries

| Library | What is there | Open by default |
|---|---|---|
| base | all but `dofile` and `loadfile`; `load` takes source text only | always |
| `string` | all but `string.dump`: patterns, `format` and `pack` included | yes |
| `table`, `math`, `utf8`, `coroutine` | all | yes |
| `os` | `time`, `clock`, `date`, `difftime`, and `setlocale` for the "C" locale | no |
| `debug` | all but `debug.debug` and `debug.setcstacklimit` | no |
| `io`, `package`, `require` | nothing | |

The program chooses which libraries a state opens ([Sandboxing](../crates/moonlet/manual/04-sandboxing.md)). JSON is a crate beside the engine, with lua-cjson's interface ([its manual](../crates/moonlet-json/manual/README.md)).

## Left out by design

`require` of files, `io`, binary chunks (`string.dump`), the C API, and userdata. A host gives scripts its objects as tables and host functions; the value types are nil, booleans, numbers, strings, tables, functions and coroutines. [For script authors](../crates/moonlet/manual/08-scripts.md#what-is-not) says what to use instead.

## Where it differs from C Lua

The differential tests compare output byte for byte. These differences are deliberate, or left open by the manual:

- **Order and identity:** `pairs` visits a table's hash part in another order, addresses in `tostring` differ, and `#` on a table with holes may give another border than C Lua does.
- **Lua 5.4 as the manual defines it,** without the 5.3 compatibility of lua.org's default build: no `__le` from `__lt`, no `math.pow` and the like.
- **Limits are the engine's own:**
  - 200,000 frames and a million stack slots. C Lua counts slots, so very deep recursion stops at another depth, and a traceback skips another number of levels;
  - `pcall` may nest as deep as calls do, where C Lua stops at about 200 C levels;
  - a `__call` chain stops at 2,000;
  - steps, and memory while compiling too, count against [the host's limits](../crates/moonlet/manual/03-limits.md).
- **Errors:** a `__close` that runs because of an error runs above the function that failed, where C Lua first drops the frames down to the `pcall`. Only a traceback or `error(msg, 2)` inside such a `__close` shows it.
- **Hooks:** a count hook counts moonlet's instructions, which are C Lua's for most code but not for every expression. Line hooks report C Lua's lines, with one exception known: after an inner loop left by `break`, an `if true then break end` that comes next reports no line.
- **Time:** `os.date` treats UTC as local time. `os.time` gives -1 for 1969-12-31 23:59:59, which C Lua refuses: the C library's `mktime` returns -1 for that second and for its errors alike.

## The engine around them

- **The garbage collector** is incremental: steps of under a millisecond with millions of live objects. It has weak tables with ephemerons and finalizers (`__gc`), and `Lua::close()` runs every finalizer at the end. Memory is counted exactly.
- **The embedding API** has states, globals, host functions with typed arguments, byte strings, tables walked and built from the host, chunks with their own environment, calls that can pause, and coroutines driven by the host. A host function's bad argument reads as a library function's does: `f.lua:3: bad argument #1 to 'send' (string expected, got table)`.
- **A library outside the engine** can be held to the same limits as the engine's own ([Writing a library](../crates/moonlet/manual/07-libraries.md)):
  - `Lua::charge_steps` charges its work against the step limit;
  - a `Buffer` counts what it builds against the memory limit;
  - `Lua::error_with_position` raises errors with the caller's position;
  - `moonlet::number::format_g` writes numbers as `string.format` does;
  - tables' metatables can be read and set raw, and handles compare by identity.

## Coming from mlua

The embedding API has the shape and most of the names of [mlua](https://crates.io/crates/mlua)'s. This list compares it with mlua 0.12.3.

**The same calls,** with the same meaning:

| Type | Methods |
|---|---|
| `Lua` | `new`, `new_with`, `globals`, `load`, `create_function`, `create_table`, `create_table_from`, `create_table_with_capacity`, `create_sequence_from`, `create_string`, `create_thread`, `set_memory_limit`, `used_memory`, `gc_collect` |
| a chunk | `set_name`, `set_environment`, `exec`, `eval`, `call`, `into_function` |
| `Table` | `get`, `set`, `raw_get`, `raw_set`, `len`, `raw_len`, `is_empty`, `push`, `contains_key`, `pairs`, `sequence_values`, `set_metatable` |
| `Function`, `Thread` | `call`; `resume`, `status` |

**Different:**

- `Table::metatable` returns a `Result`.
- The function given to `set_warning_function` takes the message alone, and returns nothing.
- A `Variadic` cannot end a tuple; a `MultiValue` takes such arguments.
- A state is neither `Send` nor `Sync`; there is no feature that changes it.
- `LuaOptions` has no options.

**Not there:**

- userdata and scopes;
- async functions and calls;
- hooks and interrupts set from the host;
- registry values and application data;
- conversion through serde;
- loading C modules, and the raw C state.

**Only in moonlet:**

- `Lua::set_step_limit` and `charge_steps`;
- `Function::start`, `Call::resume` and `yield_function`, for calls that pause ([Pausing](../crates/moonlet/manual/06-pausing.md));
- a `Buffer` that counts against the memory limit (mlua has another type of that name);
- `error_with_position`, and `loaded()`, the table of loaded modules.
