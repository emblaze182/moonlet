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
for _, s in ipairs{"[NaN]", "[nan]", "[Infinity]", "[-inf]", "[0x10]", "[1]", "[+1]", "[01]", "[1.]"} do dec(n, "decode no invalid " .. s, s) end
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
n = json.new() n.decode_allow_comment(true)
for _, s in ipairs{"[1,/*x*/2]", "[1 // c\n,2]", "/* a */ [1]", "[1]//", "[1]/*", "[1,/*/2]", "/ [1]"} do dec(n, "comment " .. string.format("%q", s), s) end
n = json.new() n.encode_keep_buffer(false)
enc(n, "no keep buffer", {1, "x"})
