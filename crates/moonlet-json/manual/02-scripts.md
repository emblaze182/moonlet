# For script authors

`json` and `json.safe` have lua-cjson's functions, defaults and messages. A script written for lua-cjson runs by changing the name it loads. This chapter says what that interface does in moonlet, and lists every place where it differs from lua-cjson.

## Decoding

`json.decode(text)` returns the Lua value of a JSON text:

| JSON | Lua |
|---|---|
| object | a table with string keys |
| array | a table with keys 1, 2, 3, ... |
| string | a string: escapes decoded, `\u` surrogate pairs joined into one character |
| number | an integer when it is written as one (`42`, `-7`), a float otherwise (`1.0`, `1e2`) |
| `true`, `false` | booleans |
| `null` | `json.null` |

- **Lenient numbers:** by default, as in lua-cjson, a number may start with `+`, have leading zeros, be hexadecimal (`0x1F`), or be `inf`, `Infinity` or `nan`, in either case.
- **Any byte:** strings keep bytes that are not UTF-8, and raw control characters, as they are.
- **The end of the text:** a zero byte ends the text, as in lua-cjson, so `"[1]\0x"` decodes as `[1]`.
- **A number as the text:** a number passed to `decode` is read as its text: `json.decode(5)` is `5`.
- **Every table is made at its size,** so a decoded array holds no spare room.
- **Errors** name the token and its position as lua-cjson's do, for example `Expected comma or array end but found T_INTEGER at character 4`.

## Encoding

`json.encode(value)` returns the JSON text of a Lua value:

| Lua | JSON |
|---|---|
| `nil`, `json.null` | `null` |
| a boolean | `true`, `false` |
| an integer | its digits: `9223372036854775807` |
| a float | 14 significant digits, as `%.14g` writes it: `0.33333333333333`, `9.2233720368548e+18`; a whole float has no point, so `1.0` is `1` |
| a string | in quotes, `"`, `\` and `/` escaped, control bytes and byte 127 as `\u00XX`, every other byte as it is |
| `json.empty_array` | `[]` |
| a table | an array or an object, as below |

**A table is an array** when every key is a whole number from 1, and it is not excessively sparse:
- the elements go from 1 to the largest key, holes written `null`: `{1, nil, 3}` is `[1,null,3]`;
- excessively sparse means the largest key is over 10 and more than twice the number of elements, so `{[1] = "a", [4] = "d"}` is `["a",null,null,"d"]` but `{[1] = "a", [11] = "k"}` is an error;
- a whole number counts however large, `math.huge` included, so `{[2^53] = 1}` is the sparse error too. lua-cjson does the same when built for ARM; built for x86-64, it takes a key from 2^31 up, or `math.huge`, as any other key, and the table as an object. moonlet-json gives the ARM result on every machine.

**Every other table is an object:**
- string keys as they are, number keys as their text in quotes (`{[1.5] = true}` is `{"1.5":true}`);
- any other key is an error;
- an empty table is `{}`.

**The keys come in the table's own order,** which is not the order they were set in, and not C Lua's either. A script that needs a fixed order (to compare texts, or to sign them) asks for sorted keys:

```lua
local json = require "json"
local sorted = json.new()          -- a module with settings of its own
sorted.encode_sort_keys(true)      -- keys in the byte order of their texts
print(sorted.encode{b = 1, a = 2}) --> {"a":2,"b":1}
```

**Metatables tell `encode` how to write a table:**
- `json.array_mt` makes it an array of `#t` elements, read raw, so an empty one is `[]`;
- `json.empty_array_mt` makes it an array in every case:
  - a table whose keys are all indexes is written to its largest index, holes `null`, the elements read through `__index`; too sparse, it is the sparse error;
  - any other table, and a sparse one that `encode_sparse_array` converts, gives its elements up to `#t`, read raw, so a table without them is `[]`, empty or not;
- any other metatable with a `__len`, `json.empty_array_mt` too if a script gives it one, makes it a proxy: `__len` gives the length, and the elements are read through `__index`.

**Errors:**
- a function or a coroutine: `Cannot serialise function: type not supported`, or `thread`;
- NaN or an infinity: `Cannot serialise number: must not be NaN or Infinity`;
- a table nested more than 1,000 deep, a table that holds itself included: `Cannot serialise, excessive nesting (1001)`.

## `json.null` and the array markers

- **`json.null`** is what JSON `null` decodes to, and what encodes as `null`.
  - Compare with it: `v == json.null`.
  - It is true in a condition, as in lua-cjson, so `if v then` does not tell it from a value.
  - It can be a table key.
  - Indexing or calling it is an error.
- **`json.array_mt`, `json.empty_array_mt` and `json.empty_array`** are the markers lua-cjson has for arrays.

`json` and `json.safe` share all four, and so does every module `new()` makes from them.

## Errors: `json` and `json.safe`

- **`json` raises its errors,** with the position of the Lua code that called it, as a library function's errors have it:
  `script.lua:7: Expected value but found T_END at character 4`. A `pcall` catches them.
- **`json.safe` returns `nil` and the message** instead, without a position, so a script runs on without a `pcall` around each call:

  ```lua
  local safe = require "json.safe"
  local value, err = safe.decode(text)
  if not value then log("bad request: " .. err) return end
  ```

  It reports every error of the text or the value, an argument of the wrong type or number, and running out of memory, after which the state goes on.
- **The step limit is never reported:** it stops the script in both modules, as it stops everything else.

## Where it differs from lua-cjson

1. **`json.null` and `json.empty_array` are functions,** where lua-cjson's are light userdata, which moonlet does not have.
   - `type(json.null)` is `"function"`, and `tostring` shows a function.
   - What scripts rely on holds: comparing with `==`, `type(v) == "table"` being false for it (so a walk over decoded data does not take `null` for an empty object), truth in a condition, use as a table key.
   - Calling one is an error, `attempt to call json.null`.
2. **`_NAME` is `"json"`,** and `_VERSION` is the crate's version.
3. **An integer past 64 bits is read as a float,** as Lua's own `tonumber` reads it: `100000000000000000000` decodes to `1e+20`. lua-cjson cuts it to `math.maxinteger` or `math.mininteger`.
4. **`json.safe` reports a wrong number of arguments** as it reports every other error (`nil`, and `bad argument #1 to '?' (expected 1 argument)`), where `cjson.safe` raises it.
5. **`encode` may be called from inside a `__len` or an `__index` that `encode` runs,** and each call writes its own text. With lua-cjson the outer text comes out broken: the inner call's text is mixed into it.
6. **An error value that is not a string,** raised from a `__len` or an `__index` that `encode` runs, reaches the script as the text `(error object is a table value)`, as through every host function ([chapter 5 of moonlet's manual](../../moonlet/manual/05-errors.md)). lua-cjson passes the table on.
7. **`encode_keep_buffer` has no effect:** it is accepted and returned, and no buffer is kept between calls.
8. **A setting changed during a call** takes effect at the next call ([Settings](04-settings.md)).
