# Settings

Each module has its own settings: `json`, `json.safe`, and every module `new()` makes from either. A setting function changes the module it belongs to and no other. Called with no argument, or with `nil`, it changes nothing and returns the setting. Called with a value, it returns the setting after the change.

```lua
local json = require "json"
local api = json.new()               -- a raising module with settings of its own
api.encode_sort_keys(true)
api.encode_indent("  ")
api.encode_invalid_numbers("null")
print(api.encode{b = 1, a = {1/0, 2}})
--> {
-->   "a": [
-->     null,
-->     2
-->   ],
-->   "b": 1
--> }
```

`json.safe.new()` makes a module that reports its errors, as `json.safe` does. A bad argument to a setting function is raised in both kinds of module, as in lua-cjson: `json.safe.encode_sort_keys("maybe")` raises `bad argument #1 to 'encode_sort_keys' (invalid option 'maybe')`.

## Flags

A flag takes `true`, `false`, `"on"` or `"off"`.

| Setting | Default | When on |
|---|---|---|
| `encode_empty_table_as_object` | on | an empty table is `{}`; off, it is `[]` |
| `encode_escape_forward_slash` | on | `/` is written `\/` |
| `encode_skip_unsupported_value_types` | off | functions and coroutines are left out instead of an error: an array element or an object entry, with its key |
| `encode_sort_keys` | off | an object's keys come in the byte order of their texts |
| `encode_keep_buffer` | on | no effect in moonlet-json, which keeps no buffer between calls; accepted so that scripts that set it run |
| `decode_invalid_numbers` | on | numbers as lua-cjson reads them by default: `+1`, `01`, `1.`, `0x10`, `nan`, `inf` and `Infinity`; off, only JSON's numbers |
| `decode_array_with_array_mt` | off | every decoded array gets `json.array_mt`, so an empty one encodes again as `[]` |
| `decode_allow_comment` | off | `/* ... */` and `// ...` are read as white space |

## Numbers and limits

| Setting | Default | |
|---|---|---|
| `encode_number_precision(n)` | 14 | significant digits of floats, 1 to 16 |
| `encode_invalid_numbers(setting)` | `false` | NaN and the infinities: `false` an error, `true` written `NaN`, `Infinity`, `-Infinity` (which JSON does not have), `"null"` written `null` |
| `encode_max_depth(n)` | 1000 | tables nested deeper are an error; 1 to 2147483647 |
| `decode_max_depth(n)` | 1000 | arrays and objects nested deeper are an error; 1 to 2147483647 |
| `encode_sparse_array(convert, ratio, safe)` | `false, 2, 10` | an array is excessively sparse when `ratio` is not 0, its largest index is over `safe`, and it is over `ratio` times its number of elements. Then it is an error, or an object when `convert` is true. Each of the three changes only when given; the function returns all three. |

## Layout

`encode_indent(indent)` lays the text out on lines, each nested level indented by the string `indent`. A number is taken as its text. The empty string, the default, writes everything on one line.

With an indent, an encode holds the text twice for a moment, on one line and laid out, both counted against the memory limit.

## When a change takes effect

A call reads its module's settings when it starts. A setting changed while it runs, from a `__len` or `__index` that `encode` calls or from a finalizer, takes effect at the next call.
