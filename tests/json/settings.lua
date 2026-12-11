-- The settings of json, compared with lua-cjson. Each part uses a module of
-- its own (json.new), so settings do not leak from one part to the next.
local json = require "json"

local function show(...)
  local out = {}
  for i = 1, select("#", ...) do
    local v = select(i, ...)
    if v == json.null then v = "<null>" elseif type(v) == "table" then v = "<table>" end
    out[#out + 1] = tostring(v)
  end
  return table.concat(out, " ")
end
local function try(label, f)
  local r = table.pack(pcall(f))
  print(label, r[1] and show(table.unpack(r, 2, r.n)) or ("error: " .. tostring(r[2])))
end

-- Each setting alone: its default, a change, what a bad value does.
local m = json.new()
try("defaults", function ()
  return m.encode_sparse_array(), m.encode_max_depth(), m.decode_max_depth(), m.encode_number_precision(),
    m.encode_keep_buffer(), m.encode_invalid_numbers(), m.decode_invalid_numbers(),
    m.encode_empty_table_as_object(), m.decode_array_with_array_mt(), m.encode_escape_forward_slash(),
    m.encode_skip_unsupported_value_types(), m.encode_indent(), m.encode_sort_keys(), m.decode_allow_comment()
end)
for _, name in ipairs{"encode_keep_buffer", "encode_empty_table_as_object", "decode_array_with_array_mt",
                      "encode_escape_forward_slash", "encode_skip_unsupported_value_types", "encode_sort_keys",
                      "decode_allow_comment", "encode_invalid_numbers", "decode_invalid_numbers"} do
  for _, v in ipairs{true, false, "on", "off", "null", "yes", 1, 0, {}} do
    local n = json.new()
    try(name .. " " .. tostring(type(v) == "table" and "{}" or v), function () return n[name](v), n[name]() end)
  end
  local n = json.new()
  try(name .. " nil", function () return n[name](nil), n[name]() end)
  try(name .. " two", function () return n[name](true, false), n[name]() end)
end
for _, v in ipairs{0, 1, 2, 10, 1000, 2^31, -1, 1.5, "5", "x", true} do
  local n = json.new()
  try("encode_max_depth " .. tostring(v), function () return n.encode_max_depth(v), n.encode_max_depth() end)
  try("decode_max_depth " .. tostring(v), function () return n.decode_max_depth(v), n.decode_max_depth() end)
end
for _, v in ipairs{0, 1, 2, 14, 15, 16, 17, -1, 1.5, "3", "x"} do
  local n = json.new()
  try("encode_number_precision " .. tostring(v), function () return n.encode_number_precision(v), n.encode_number_precision() end)
end
for _, v in ipairs{"  ", "\t", "", "x", 2, true} do
  local n = json.new()
  try("encode_indent " .. string.format("%q", tostring(v)), function () return n.encode_indent(v), n.encode_indent() end)
end
for _, args in ipairs{{true}, {false}, {true, 3}, {true, 3, 5}, {nil, 0}, {nil, nil, 0}, {"on"}, {1}, {true, -1},
                      {true, 1.5}, {true, "x"}, {true, 2, -1}} do
  local n = json.new()
  try("encode_sparse_array " .. show(table.unpack(args, 1, 3)), function ()
    return n.encode_sparse_array(table.unpack(args, 1, 3)), "|", n.encode_sparse_array()
  end)
end

-- The arguments as Lua reads them, and their count.
local P = table.pack
local function call(name, label, args)
  local n = json.new()
  try(name .. " " .. label, function () return n[name](table.unpack(args, 1, args.n)), "|", n[name]() end)
end
for _, case in ipairs{{"none", P()}, {"nil", P(nil)}, {"two", P(5, 6)}, {"nil two", P(nil, 6)}, {"0x10", P("0x10")},
                      {"spaces", P(" 7 ")}, {"1e2", P("1e2")}, {"3.0", P(3.0)}, {"'3.0'", P("3.0")}, {"inf", P(1/0)},
                      {"nan", P(0/0)}, {"-0.0", P(-0.0)}, {"2^53", P(2^53)}, {"max", P(2147483647)}, {"table", P({})},
                      {"false", P(false)}, {"function", P(print)}} do
  call("encode_max_depth", case[1], case[2])
  call("decode_max_depth", case[1], case[2])
  call("encode_number_precision", case[1], case[2])
end
for _, case in ipairs{{"none", P()}, {"nil", P(nil)}, {"three nils", P(nil, nil, nil)}, {"four", P(true, 2, 3, 4)},
                      {"four nils", P(nil, nil, nil, nil)}, {"true '3'", P(true, "3")}, {"off 1", P("off", 1)},
                      {"ratio 2^31", P(true, 2^31)}, {"max max", P(true, 2147483647, 2147483647)},
                      {"safe 'x'", P(true, nil, "x")}, {"safe 1.5", P(true, nil, 1.5)}, {"table", P({})},
                      {"ratio table", P(true, {})}, {"zeros", P(false, 0, 0)}, {"nil -1", P(nil, -1)},
                      {"nil nil -1", P(nil, nil, -1)}, {"nil 1.5", P(nil, 1.5)}, {"safe 2^31", P(nil, nil, 2^31)},
                      {"ratio ' 4'", P(nil, " 4")}, {"ratio false", P(true, false)}, {"safe false", P(nil, nil, false)},
                      {"function", P(print)}} do
  call("encode_sparse_array", case[1], case[2])
end
for _, case in ipairs{{"none", P()}, {"nil", P(nil)}, {"two", P("  ", 1)}, {"2.0", P(2.0)}, {"2.5", P(2.5)},
                      {"-1", P(-1)}, {"table", P({})}, {"false", P(false)}, {"function", P(print)}} do
  call("encode_indent", case[1], case[2])
end
for _, case in ipairs{{"'true'", P("true")}, {"'ON'", P("ON")}, {"' on'", P(" on")}, {"'off '", P("off ")},
                      {"2.5", P(2.5)}, {"-0.0", P(-0.0)}, {"1e100", P(1e100)}, {"function", P(print)},
                      {"nil two", P(nil, true)}} do
  call("encode_sort_keys", case[1], case[2])
  call("encode_invalid_numbers", case[1], case[2])
end
try("encode_invalid_numbers null kept", function () local n = json.new() n.encode_invalid_numbers("null") return n.encode_invalid_numbers() end)
try("new has defaults", function () local n = json.new() n.encode_indent("zz") n.encode_max_depth(3) local o = n.new() return o.encode_indent(), o.encode_max_depth() end)

-- What the settings do.
local function enc(m2, label, v) try(label, function () return m2.encode(v) end) end
local function dec(m2, label, s) try(label, function () local v = m2.decode(s) return type(v) == "table" and m2.encode(v) or v end) end
local n = json.new() n.encode_sparse_array(true)
enc(n, "sparse convert [1000]", {[1000] = 1}) enc(n, "sparse convert [11]", {[11] = 1}) enc(n, "sparse convert [10]", {[10] = 1})
n = json.new() n.encode_sparse_array(false, 0)
enc(n, "sparse ratio 0", {[1000] = 1})
n = json.new() n.encode_sparse_array(false, 3, 2)
enc(n, "sparse ratio 3 safe 2 [3]", {[3] = 1}) enc(n, "sparse ratio 3 safe 2 [4]", {[4] = 1}) enc(n, "sparse ratio 3 safe 2 [1,7]", {1, [7] = 1})
n = json.new() n.encode_max_depth(2)
enc(n, "max depth 2: [[]]", {{}}) enc(n, "max depth 2: [[[]]]", {{{}}})
n = json.new() n.decode_max_depth(2)
dec(n, "decode depth 2: [[]]", "[[]]") dec(n, "decode depth 2: [[[]]]", "[[[]]]") dec(n, "decode depth 2: {\"a\":{\"b\":{}}}", '{"a":{"b":{}}}')
for p = 1, 16 do
  n = json.new() n.encode_number_precision(p)
  enc(n, "precision " .. p, {1/3, 123456.789, 0.1, 2^60 + 0.0, 1e-5, 100.0, 12345678901234567890.0})
end
for _, mode in ipairs{true, false, "null"} do
  n = json.new() n.encode_invalid_numbers(mode)
  enc(n, "encode invalid " .. tostring(mode), {0/0, 1/0, -1/0})
end
n = json.new() n.decode_invalid_numbers(false)
for _, s in ipairs{"[NaN]", "[nan]", "[Infinity]", "[-inf]", "[0x10]", "[1]", "[+1]", "[01]", "[1.]",
                   "0X", "0X1f", "0X0", "0Xg", "0X ", "-0X", "[1,0X]", "0x", "-0x1", "1X", "0a", "0e", "-01", "0-"} do
  dec(n, "decode no invalid " .. s, s)
end
n = json.new() n.encode_empty_table_as_object(false) n.encode_sort_keys(true)
enc(n, "empty as array", {a = {}, b = {{}}}) enc(n, "empty as array top", {})
enc(json, "empty_array", {json.empty_array, {json.empty_array}})
enc(json, "array_mt", {setmetatable({}, json.array_mt), setmetatable({1, nil, 3}, json.array_mt), setmetatable({a = 1}, json.array_mt)})
enc(json, "empty_array_mt", {setmetatable({}, json.empty_array_mt), setmetatable({1}, json.empty_array_mt)})
n = json.new() n.decode_array_with_array_mt(true)
try("array_mt on decode", function () local v = n.decode('[[],{},[1]]') return getmetatable(v) == n.array_mt, getmetatable(v[1]) == n.array_mt, getmetatable(v[2]), n.encode(v) end)
try("array_mt shared", function () return json.array_mt == n.array_mt, json.null == n.null, json.empty_array == n.empty_array end)
n = json.new() n.encode_escape_forward_slash(false)
enc(n, "no slash escape", "a/b")
n = json.new() n.encode_skip_unsupported_value_types(true) n.encode_sort_keys(true)
enc(n, "skip unsupported", {1, print, 3, a = print, b = 2}) enc(n, "skip top", print) enc(n, "skip only", {print})
n = json.new() n.encode_indent("  ") n.encode_sort_keys(true)
enc(n, "indent", {a = {1, 2, {b = {}}}, c = "x", d = {}})
enc(n, "indent scalar", 1) enc(n, "indent string", "a") enc(n, "indent empty", {}) enc(n, "indent empty_array", json.empty_array)
enc(n, "indent arrays", {{1}, {}, {{}}}) enc(n, "indent deep", {{{{1}}}}) enc(n, "indent holes", {1, nil, 3})
enc(n, "indent array_mt", {setmetatable({}, json.array_mt), setmetatable({}, json.empty_array_mt), setmetatable({a = 1}, json.empty_array_mt)})
enc(n, "indent proxy", {setmetatable({}, {__len = function () return 2 end}), setmetatable({}, {__len = function () return 0 end})})
enc(n, "indent keys", {["a b"] = "c\nd/e", [1.5] = 1}) enc(n, "indent strings", {["[ ]"] = "{ },:", q = 'a"b', s = "x\\", t = "\\\"", u = {"]", "}", ",", " ", "[]", "\\\\"}}) enc(n, "indent restart", {{1, 2, x = 3}}) enc(n, "indent error", {a = {print}})
n.encode_skip_unsupported_value_types(true)
enc(n, "indent skip", {1, print, 2}) enc(n, "indent skip first", {print, 1}) enc(n, "indent skip all", {print})
enc(n, "indent skip object", {a = print, b = 1}) enc(n, "indent skip object all", {a = print})
enc(n, "indent skip nested", {a = {print}, b = {c = print}, d = {{print}}, e = {print, {}}})
n.encode_empty_table_as_object(false)
enc(n, "indent empty as array", {a = {}, b = {print}})
for _, indent in ipairs{"\t", "x", "", 2, string.rep(" ", 300)} do
  n = json.new() n.encode_indent(indent) n.encode_sort_keys(true)
  enc(n, "indent " .. #tostring(indent), {a = {1, {b = 2, c = {{{{}}}, {3}}}}, d = "e"})
end
n = json.new() n.encode_indent("  ")
enc(n, "indent unsorted", {k = {1, {j = true}}})
n = json.new() n.decode_allow_comment(true)
for _, s in ipairs{"[1,/*x*/2]", "[1 // c\n,2]", "/* a */ [1]", "[1]//", "[1]/*", "[1,/*/2]", "/ [1]"} do dec(n, "comment " .. string.format("%q", s), s) end
n = json.new() n.encode_keep_buffer(false)
enc(n, "no keep buffer", {1, "x"})
