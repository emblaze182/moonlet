-- json.decode, compared with lua-cjson. Values are shown the same in every
-- engine: integers and floats apart, strings quoted, keys sorted.
local json = require "json"

local function show(v)
  if v == json.null then return "null" end
  local t = type(v)
  if t == "string" then return string.format("%q", v) end
  if t == "number" then
    if math.type(v) == "integer" then return tostring(v) end
    return string.format("%.17g", v) .. "f"
  end
  if t ~= "table" then return tostring(v) end
  local keys = {}
  for k in pairs(v) do keys[#keys + 1] = k end
  table.sort(keys, function (a, b) return show(a) < show(b) end)
  local out = {}
  for _, k in ipairs(keys) do out[#out + 1] = show(k) .. "=" .. show(v[k]) end
  return (getmetatable(v) == json.array_mt and "array_mt" or "") .. "{" .. table.concat(out, ",") .. "}"
end
local function dec(label, text)
  local r = table.pack(pcall(function () return json.decode(text) end))
  print(label, r[1] and show(r[2]) or ("error: " .. tostring(r[2])), r.n > 2 and ("+" .. (r.n - 2)) or "")
end

-- Top-level values.
for _, s in ipairs{"0", "1", "-1", "-0", "1.0", "1.5", "-1.5", "1e2", "1E+2", "1e-2", "0.0", "-0.0",
                   "123456789012345678", "9007199254740993", "9223372036854775807", "9223372036854775808",
                   "-9223372036854775808", "-9223372036854775809", "1e400", "-1e400", "1e-400",
                   "0.1", "3.141592653589793", "100000000000000000000", "1" .. string.rep("0", 400)} do
  dec("number " .. s:sub(1, 30), s)
end
for _, s in ipairs{"0x10", "0X1f", "-0x10", "NaN", "nan", "-nan", "Infinity", "-Infinity", "infinity", "inf",
                   "-inf", "+1", "01", "00", "-", "1.", ".5", "1e", "1e+", "1.5e3.2", "- 1"} do
  dec("odd number " .. s, s)
end
for _, s in ipairs{"true", "false", "null", '"s"', "[]", "{}", "[1,2,3]", '{"a":1}', " [ 1 , 2 ] ",
                   "\t\n\r [1]\n", "[null,1,null]", "[null]", '{"a":null}', '{"a":1,"a":2}',
                   '{"1":1,"2":2}', '[[[]]]', '[{"a":[{}]}]', "[true,false]"} do
  dec("value " .. s, s)
end

-- Strings and escapes.
for _, s in ipairs{[["\"\\\/\b\f\n\r\t"]], [["Aé€"]], [["😀"]], [["😀"]],
                   [["\ud83d"]], [["\ude00"]], [["\ud83dx"]], [["\ud83dA"]], [["\u0000"]], [["a\u0000b"]],
                   [["\u00"]], [["\uzzzz"]], [["\x41"]], [["\a"]], [["\'"]], '"caf\xc3\xa9"', '"\xff\xfe"',
                   '"tab\there"', '"line\nbreak"', '"\1"', '"\127"', '"unterminated', '"\\', '"\\u'} do
  dec("string " .. string.format("%q", s), s)
end

-- Malformed texts.
for _, s in ipairs{"", " ", "[", "]", "{", "}", "[1,]", "[,1]", "[1 2]", "[1,,2]", '{"a"}', '{"a":}', '{"a" 1}',
                   '{a:1}', "{1:1}", '{"a":1,}', '{,"a":1}', "[1] x", "[1]]", "1 2", "tru", "nul", "nulll",
                   "True", "NULL", "'s'", "\0", "[1]\0", "/", "//", "[1,/*x*/2]", "#"} do
  dec("bad " .. string.format("%q", s), s)
end

-- Depth: 1000 levels decode, 1001 do not.
local function depth(n) local ok, v = pcall(json.decode, string.rep("[", n) .. string.rep("]", n)) return ok and "ok" or v end
print("depth 1000", depth(1000)) print("depth 1001", depth(1001))
print("objects 1001", pcall(function () return json.decode(string.rep('{"a":', 1001) .. "1" .. string.rep("}", 1001)) end))

-- Arguments.
local function arg(label, ...) local a = table.pack(...) print(label, pcall(function () return json.decode(table.unpack(a, 1, a.n)) end)) end
arg("no argument") arg("nil", nil) arg("number", 1) arg("table", {}) arg("two", "1", "2") arg("boolean", true)
