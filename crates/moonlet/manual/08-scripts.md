# For script authors

This chapter is for people who write scripts that a program embedding moonlet runs. The language is Lua 5.4, as the [Lua 5.4 Reference Manual](https://www.lua.org/manual/5.4/) defines it, and what the manual says holds in moonlet except where this chapter says otherwise.

## What is there

- **The whole language:**
  - integers and floats as the manual gives them;
  - metatables and every metamethod;
  - closures, varargs and `goto`;
  - to-be-closed variables;
  - coroutines;
  - error messages as C Lua writes them.
- **The base library**, always.
- **Other libraries** if the program opens them: `string` (patterns, `format`, `pack`), `table`, `math`, `utf8` and `coroutine` usually; `os` and `debug` rarely.
- **The program's own functions and libraries.** Its documentation says what they are.

## What is not

| Missing | Instead |
|---|---|
| `io`, `dofile`, `loadfile` | the program gives scripts what they may read or write |
| `require` and `package` | libraries are globals, unless the program gives a `require` of its own |
| `string.dump` and binary chunks | `load` takes source text |
| `os.execute`, `os.getenv`, `os.exit`, `os.remove`, `os.rename`, `os.tmpname` | — |
| `os.setlocale` for any locale but "C" | — |
| `debug.debug` | — |
| userdata | the program's objects are tables |
| the 5.3 compatibility of lua.org's default build: `math.pow`, `__le` from `__lt` and the like | Lua 5.4's own functions |

`print` writes wherever the program sends it, which may be nowhere. `warn` is off until the script turns it on with `warn("@on")`, and goes wherever the program sends it.

## Limits

The program may limit what a script does. The errors that come from limits are these:

| Limit | What the script sees |
|---|---|
| memory | the error "not enough memory", which `pcall` can catch |
| steps (the work a call may do) | the script stops; `pcall` cannot catch it |
| depth of Lua calls: 200,000 frames, or a million stack slots | "stack overflow", which `pcall` can catch |
| 200 calls through the program's functions, or 200 levels of nesting in source text | "C stack overflow", which `pcall` can catch |

- **Steps:** loops, calls, and the library functions' work count, including the collector's. A script that needs more than its limit gets more only from the program.
- **Finalizers** (`__gc`) run under the limits of whatever call is running when they run.

## Where moonlet differs from C Lua

Differences the manual allows, or that come from moonlet being another implementation:

- **Order:** `pairs` visits a table's entries in another order than C Lua does. The manual leaves the order open, and code should not depend on it.
- **Borders:** `#` on a table with holes may give another border than C Lua's. Both are borders, as the manual allows.
- **Addresses:** `tostring` of a table or function shows other addresses.
- **Errors:**
  - A syntax error anywhere in a chunk is reported before a `goto` or `break` error, or an assignment to a `<const>` variable. moonlet parses the whole chunk before it compiles it.
  - A function of the program's, called with no name (passed as an argument, say), is `'?'` in a bad argument's message.
  - A `__close` run because of an error runs above the function that failed. C Lua first drops the frames down to the `pcall`. Only a traceback, or `error(msg, 2)`, inside such a `__close` can see the difference.
- **Depth:** recursion stops at another depth than in C Lua, and a traceback after a stack overflow skips another number of levels. `pcall` nests as deep as calls do; C Lua stops at about 200.
- **Hooks:** a count hook counts moonlet's instructions. They are C Lua's for most code but not for every expression. Line hooks report C Lua's lines.
- **Time:**
  - `os.date` treats UTC as local time;
  - `os.time` gives -1 for 1969-12-31 23:59:59 (C Lua refuses that second).

Apart from these, a script gets the same results from moonlet as from C Lua 5.4. moonlet's tests check that against the official test suite, and against C Lua 5.4.7, output compared byte for byte.
