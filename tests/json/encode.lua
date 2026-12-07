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
enc("[{}]", {[{}] = 1}) enc("[2^53]", {[2^53] = 1})
senc("mixed", {1, 2, a = 3}) senc("keys", {b = 1, a = 2, c = {z = 1, y = 2}, [10] = 3, [2] = 4, ["9"] = 5})
senc("int keys", {[1] = 1, [2] = 2, [4] = 4, x = 0})

-- What cannot be encoded.
enc("function", print) enc("thread", coroutine.create(print))
enc("in array", {1, print}) enc("in object", {a = print})
local t = {} t[1] = t enc("cycle", t)
local deep = {} for _ = 1, 999 do deep = {deep} end
try("depth 1000", function () return #json.encode(deep) end)
deep = {deep} try("depth 1001", function () return #json.encode(deep) end)

-- Arguments.
try("no argument", function () return json.encode() end)
try("two arguments", function () return json.encode(1, 2) end)
