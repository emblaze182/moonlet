-- json.encode, compared with lua-cjson. Objects with more than one key are
-- encoded with sorted keys: their order otherwise follows the table's.
local json = require "json"
local sorted = json.new() sorted.encode_sort_keys(true)

local function try(label, f, ...)
  local r = table.pack(pcall(f, ...))
  print(label, r[1] and r[2] or ("error: " .. tostring(r[2])))
end
local function enc(label, v) try(label, function () return json.encode(v) end) end
local function senc(label, v) try(label, function () return sorted.encode(v) end) end

-- Scalars.
enc("nil", nil) enc("true", true) enc("false", false) enc("null", json.null)
enc("empty_array", json.empty_array)
for _, n in ipairs{0, 1, -1, 42, 2147483648, 9007199254740992, 9007199254740993, -9007199254740993,
                   math.maxinteger, math.mininteger} do
  enc("int " .. n, n)
end
for _, x in ipairs{0.0, -0.0, 0.5, 0.1, 1/3, -1/3, 100.0, 3.0, 1e15, 1e16, 1e17, 123456789012345.0, 1234567890123456.0,
                   1e300, 1e-300, 5e-324, 1.7976931348623157e308, 2^63, -2^63, 1e-5, 1e-4, 123.456, 2^-1074} do
  enc("float " .. string.format("%.17g", x), x)
end
enc("nan", 0/0) enc("inf", 1/0) enc("-inf", -1/0)

-- Strings: every byte that is escaped, and some that are not.
for b = 0, 34 do enc("byte " .. b, string.char(b)) end
for _, b in ipairs{39, 47, 60, 62, 92, 127, 128, 192, 255} do enc("byte " .. b, string.char(b)) end
enc("empty", "") enc("text", "hello, world") enc("utf8", "caf\u{e9} \u{20ac} \u{1f600}")
enc("bad utf8", "\xff\xfe\xc3") enc("zero inside", "a\0b") enc("slash", "a/b</script>")
try("long", function () return #json.encode(string.rep("x\n", 100000)) end)

-- Arrays and objects.
enc("{}", {}) enc("{1,2,3}", {1, 2, 3}) enc("nested", {{{}}, {1, {2}}})
enc("hole", {1, nil, 3}) enc("[3]", {[3] = "data"}) enc("[10]", {[10] = 1}) enc("[11]", {[11] = 1})
enc("[20] of 10", (function () local t = {} for i = 1, 10 do t[i] = i end t[20] = 20 return t end)())
enc("[21] of 10", (function () local t = {} for i = 1, 10 do t[i] = i end t[21] = 21 return t end)())
enc("[1000]", {[1000] = "excessively sparse"})
enc("[0]", {[0] = 1}) enc("[-1]", {[-1] = 1}) enc("[1.0]", {[1.0] = 1}) enc("[1.5]", {[1.5] = 1})
enc('["1"]', {["1"] = 1}) enc("{a=1}", {a = 1}) enc("[true]", {[true] = 1})
enc("[{}]", {[{}] = 1}) enc("[2^31-1]", {[2^31 - 1] = 1})
-- Keys from 2^31 up are left out: lua-cjson built for ARM takes them as
-- indexes, as moonlet-json does, built for x86-64 as other keys
-- (crates/moonlet-json/tests/json.rs).
senc("mixed", {1, 2, a = 3}) senc("keys", {b = 1, a = 2, c = {z = 1, y = 2}, [10] = 3, [2] = 4, ["9"] = 5})
senc("int keys", {[1] = 1, [2] = 2, [4] = 4, x = 0})

-- What cannot be encoded.
enc("function", print) enc("thread", coroutine.create(print))
enc("in array", {1, print}) enc("in object", {a = print})
local t = {} t[1] = t enc("cycle", t)
t.k = 1 enc("cycle, an object", t)
local deep = {} for _ = 1, 999 do deep = {deep} end
try("depth 1000", function () return #json.encode(deep) end)
deep = {deep} try("depth 1001", function () return #json.encode(deep) end)

-- Tables whose keys stop coming 1, 2, 3...: arrays with holes, mixed keys.
-- Objects are shown decoded, so their order does not matter.
local function show(v)
  if v == json.null then return "null" end
  if type(v) ~= "table" then return tostring(v) end
  local keys, out = {}, {}
  for k in pairs(v) do keys[#keys + 1] = k end
  table.sort(keys, function (a, b) return tostring(a) < tostring(b) end)
  for _, k in ipairs(keys) do out[#out + 1] = tostring(k) .. "=" .. show(v[k]) end
  return "{" .. table.concat(out, ",") .. "}"
end
local function dshow(label, v) try(label, function () return show(json.decode(json.encode(v))) end) end
enc("holes", {nil, nil, 3}) enc("hole late", {1, 2, 3, nil, 5}) enc("[2],[1]", {[2] = "b", [1] = "a"})
enc("holes in a long one", (function () local t = {} for i = 1, 30 do t[i] = i end t[7], t[20] = nil, nil return t end)())
enc("[1],[3]", {[1] = 1, [3] = 3}) enc("1.0 keys", {[1.0] = 1, [2.0] = 2, [4.0] = 4})
dshow("array then a key", {1, 2, 3, a = 4}) dshow("array then 1.5", {1, 2, [1.5] = 3})
dshow("array then 0", {1, 2, [0] = 0}) dshow("hole then a key", {1, nil, 3, x = 1})
dshow("nested then a key", {{1, {2}}, {3}, k = {4}}) dshow("only a key", {k = {1, 2}})
enc("holey then sparse", (function () local t = {1, 2, nil, 4} t[100] = 1 return t end)())
enc("array beside sparse", {{1, 2, 3}, {[50] = 1}})
senc("sorted, array then a key", {1, 2, a = {3, nil, 5}}) senc("sorted, number keys", {[1] = 1, [3] = 3, [1.5] = 2, [-1] = 0})
senc("sorted, prefixes", {a = 1, ["a\0a"] = 2, ["a\0b"] = 3, [""] = 4, ab = 5})

-- lua-cjson classifies a table before it writes anything in it: the
-- table's own error comes before any error inside it, and a __len inside
-- it does not run.
local function proxy(n) return setmetatable({}, {__len = function () print("  __len ran") return n end}) end
local deep1001 = {} for _ = 1, 1001 do deep1001 = {deep1001} end
enc("function beside a sparse key", {print, [100] = 1}) enc("function deeper", {{print}, [100] = 1})
enc("nan beside a sparse key", {0/0, [100] = 1}) enc("too deep beside a sparse key", {deep1001, [100] = 1})
enc("__len beside a sparse key", {proxy(1), [100] = 1}) enc("__len deeper", {{{proxy(1)}}, [100] = 1})
enc("function before a bad key", {print, [true] = 1}) enc("__len then a function", {proxy(1), print})
enc("__len then a sparse table", {proxy(1), {[100] = 1}}) enc("bad key beside a sparse key", {{[true] = 1}, [100] = 1})
senc("sorted, bad key beside a sparse key", {{b = 1, [true] = 1}, [100] = 1})
dshow("__len beside a key", {proxy(2), k = 1}) dshow("__len deeper beside a key", {{proxy(1)}, k = 1})

-- Metatables: array_mt, empty_array_mt, a raw __len, and others, which do
-- nothing.
local A, E = json.array_mt, json.empty_array_mt
local function with(mt, t) return setmetatable(t, mt) end
enc("array_mt {a=1}", with(A, {a = 1})) enc("array_mt holes", with(A, {1, nil, 3}))
enc("array_mt [5]", with(A, {[5] = 1})) enc("array_mt [1],[100]", with(A, {[1] = 1, [100] = 2}))
enc("array_mt {a=print}", with(A, {a = print})) enc("array_mt [true]", with(A, {[true] = 1}))
enc("empty_array_mt {a=1}", with(E, {a = 1})) enc("empty_array_mt {1,a=1}", with(E, {1, a = 1}))
enc("empty_array_mt [2]", with(E, {[2] = 1})) enc("empty_array_mt [100]", with(E, {[100] = 1}))
enc("empty_array_mt {print}", with(E, {print})) enc("empty_array_mt {k=print}", with(E, {k = print}))
-- What would be an object is written as the elements up to the border,
-- raw; no holes here, so that the border is the same in both engines.
enc("empty_array_mt {1,2,3,k=1}", with(E, {1, 2, 3, k = 1}))
enc("empty_array_mt {1,2,3,[1.5]=0}", with(E, {1, 2, 3, [1.5] = 0}))
enc("empty_array_mt {1,2,3,[true]=0}", with(E, {1, 2, 3, [true] = 0}))
enc("empty_array_mt {[0]=1,1,2}", with(E, {[0] = 1, 1, 2})) enc("empty_array_mt {[-1]=1,1,2}", with(E, {[-1] = 1, 1, 2}))
enc("empty_array_mt {{1,2},'x',k=1}", with(E, {{1, 2}, "x", k = 1}))
enc("empty_array_mt {1,print,k=1}", with(E, {1, print, k = 1})) enc("empty_array_mt {1,2,k=print}", with(E, {1, 2, k = print}))
for _, n in ipairs{0, 1, 2, 2.9, -2.5, "3.7", "2", "x", true, 0/0, -1/0} do
  enc("__len " .. tostring(n), setmetatable({10, 20, 30, 40}, {__len = function () return n end}))
end
enc("__len nil", setmetatable({1}, {__len = function () end}))
enc("__len, __index", setmetatable({}, {__len = function () return 3 end, __index = function (_, k) return k * 2 end}))
enc("__len once", setmetatable({}, {__len = function () print("  __len ran") return 1 end}))
enc("__len args", setmetatable({}, {__len = function (...) return select("#", ...) end}))
enc("__len callable table", setmetatable({}, {__len = setmetatable({}, {__call = function () return 2 end})}))
local inner = setmetatable({}, {__call = function (_, t) return 2 end})
enc("__len through two __call", setmetatable({"a", "b", "c"}, {__len = setmetatable({}, {__call = inner})}))
enc("__len a number", setmetatable({}, {__len = 2}))
enc("__len raises", setmetatable({}, {__len = function () error("boom") end}))
enc("__len inside", {a = setmetatable({}, {__len = function () return 1 end, __index = function () return "x" end})})
enc("__index alone", setmetatable({}, {__index = function () return 1 end}))
enc("__pairs alone", setmetatable({}, {__pairs = function () return next, {1, 2} end}))
A.__len = function () return 2 end A.__index = function () return 7 end
enc("array_mt __len, __index", with(A, {}))
A.__len = function () return "2" end enc("array_mt __len '2'", with(A, {5}))
A.__len = function () return 1.5 end enc("array_mt __len 1.5", with(A, {5}))
A.__len = 5 enc("array_mt __len a number", with(A, {5}))
A.__len, A.__index = nil, nil
E.__len = function () return 2 end E.__index = function (_, k) return k * 10 end
enc("empty_array_mt __len, __index", with(E, {7, a = 1}))
E.__len = nil enc("empty_array_mt __index", with(E, {[2] = 1}))
E.__index = nil
local d = proxy(0) for _ = 1, 1000 do d = {d} end enc("too deep around __len", d)

-- Keys and values lua-cjson cannot write, and in which order.
enc("null as a key", {[json.null] = 1}) enc("empty_array as a key", {[json.empty_array] = 1})
senc("sorted, null as a key", {[json.null] = 1}) senc("sorted, table as a key", {[{}] = 1, a = print})
enc("-inf key", {[-1/0] = 1}) enc("nan value, bad key", {[true] = 0/0})
enc("thread in array", {coroutine.create(print)})
local mods = json.new() local m2 = mods.new()
try("new: own settings", function ()
  mods.encode_sort_keys(true)
  return table.concat({tostring(json.encode_sort_keys()), tostring(mods.encode_sort_keys()), tostring(m2.encode_sort_keys())}, " ")
end)
try("new: shared", function () return tostring(mods.null == json.null and m2.array_mt == json.array_mt) end)

-- Arguments.
try("no argument", function () return json.encode() end)
try("two arguments", function () return json.encode(1, 2) end)
