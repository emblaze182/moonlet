-- Random JSON texts, decoded by `json` and by `json.safe`, for
-- scripts/jsondiff.sh to compare moonlet-json with lua-cjson:
-- `decode.lua [seed] [count]`. A seed builds the same texts in both
-- engines (a 63-bit LCG in Lua's integers). One line per text: its number,
-- the text, and what each module made of it.
--
-- The texts: valid documents, the same with a few bytes changed, joins of
-- random pieces, numbers in every form either reads, and nesting around
-- the depth limit. Texts with an integer past 64 bits are left out: there
-- moonlet-json reads a float where lua-cjson cuts to the nearest limit, by
-- decision (tests/json.rs checks it).
local json = require "json"
local safe = require "json.safe"
local seed = math.tointeger(tonumber(arg and arg[1])) or 1
local count = math.tointeger(tonumber(arg and arg[2])) or 2000

local function rand(n)
  seed = (seed * 6364136223846793005 + 1442695040888963407) & 0x7fffffffffffffff
  return (seed >> 33) % n + 1
end
local function pick(t) return t[rand(#t)] end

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

-- Whether the text being built is to be valid: then only pieces that read
-- are drawn, lenient numbers among them (the default settings read them).
local valid = true
-- Whether numbers keep to 18 digits, so that no integer passes 64 bits:
-- a long text with one such integer would be left out whole.
local short_numbers = false

local function digits(n)
  local t = {}
  for i = 1, n do t[i] = string.char(47 + rand(10)) end
  return table.concat(t)
end
local function hex4()
  local t = {}
  for i = 1, 4 do
    local k = rand(22)
    t[i] = string.sub("0123456789abcdefABCDEF", k, k)
  end
  return table.concat(t)
end

local edges = {"0", "-0", "-0.0", "0.1", "1e308", "1.7976931348623157e308", "1.7976931348623159e308",
  "4.9e-324", "2.2250738585072014e-308", "1e-400", "1e400", "-1e400", "123456789012345678",
  "9223372036854775807", "-9223372036854775808", "3.141592653589793", "1E+2", "1e-2", "5e-1"}
local function number()
  local r = rand(14)
  if r == 1 then return pick(edges) end
  if r == 2 then
    if valid then return pick{"inf", "-inf", "Infinity", "-Infinity", "INF", "+inf", "nan", "-nan", "NaN"} end
    return pick{"infinit", "nan(1)", "nan(x_2)", "nan(", "na", "i", "-i"}
  end
  if r == 3 then
    if valid then
      return pick{"", "-", "+"} .. "0x" .. pick{"1F", "ff", "0", ".8", "1.8p3", "1p-2", "fffffffffffff",
        "1000000000000000", "1P+1", "1."}
    end
    return pick{"", "-"} .. pick{"0x", "0X", "0x", "0xg", "0x.", "0X1f", "0x8p", "0x1p+"}
  end
  if r == 4 and not valid then return pick{"", "-"} .. "." .. digits(rand(3)) end
  local s = valid and pick{"", "", "", "-", "-", "+"} or pick{"--", "-+", "+-", "-", ""}
  if rand(5) == 1 then s = s .. "0" end
  s = s .. digits(rand(4) == 1 and rand(short_numbers and 18 or 20) or rand(4))
  if rand(3) == 1 then s = s .. "." .. digits(rand(4) - 1) end
  if rand(4) == 1 then
    s = s .. pick{"e", "E"} .. pick{"", "+", "-"} .. digits(valid and rand(3) or rand(4) - 1)
  end
  return s
end

local pieces = {"a", "key", " ", "\\\"", "\\\\", "\\/", "\\b", "\\f", "\\n", "\\r", "\\t", "\\u0041",
  "\\u00e9", "\\u20AC", "\\ud83d\\ude00", "\\uD834\\uDD1E", "caf\xc3\xa9", "\xff", "\x01", "\x7f", "\t"}
local bad_pieces = {"\\x", "\\u12", "\\", "\\U0041", "\\'"}
local function str()
  local t = {}
  for i = 1, rand(6) - 1 do
    local r = rand(10)
    if r == 1 then
      local u = hex4()
      -- A lone surrogate does not read.
      if valid and u:match("^[dD][89abcdefABCDEF]") then u = "00e9" end
      t[i] = "\\u" .. u
    elseif r == 2 then
      -- A surrogate: a pair when the text is valid; else alone, or with
      -- something after it.
      local high = "\\u" .. pick{"d8", "db", "D8", "dB"} .. hex4():sub(3)
      if valid then
        t[i] = high .. "\\u" .. pick{"dc", "DF", "dd"} .. hex4():sub(3)
      else
        t[i] = pick{high, "\\udc00", "\\uDFFF"} .. pick{"", "\\u" .. hex4(), "x", "\\u", "\\udc"}
      end
    elseif r == 3 then
      local b = rand(256) - 1
      -- A raw quote or backslash ends the string or starts an escape, and
      -- a zero byte ends the text.
      if valid and (b == 34 or b == 92 or b == 0) then b = 32 end
      t[i] = string.char(b)
    elseif r == 4 and not valid then t[i] = pick(bad_pieces)
    else t[i] = pick(pieces) end
  end
  return '"' .. table.concat(t) .. '"'
end

local spaces = {"", "", "", "", " ", "\n", "\t", "\r\n  "}
local function sp() return spaces[rand(#spaces)] end
local keys = {'"a"', '"b"', '"a"', '"1"', '""', '"\\u0061"', '"long key here"'}

local function value(depth)
  local r = rand(12)
  if depth > 5 or r <= 6 then
    local s = rand(10)
    if s <= 4 then return number() end
    if s <= 7 then return str() end
    if not valid and rand(4) == 1 then return pick{"tru", "nul", "True", "nulll", "undefined", "fals"} end
    return pick{"true", "false", "null"}
  end
  local out = {}
  if r <= 9 then
    for i = 1, rand(6) - 1 do out[i] = sp() .. value(depth + 1) .. sp() end
    return "[" .. table.concat(out, ",") .. "]"
  end
  for i = 1, rand(6) - 1 do
    local k = rand(3) == 1 and str() or pick(keys)
    out[i] = sp() .. k .. sp() .. ":" .. sp() .. value(depth + 1)
  end
  return "{" .. table.concat(out, ",") .. sp() .. "}"
end

local junk = {"[", "]", "{", "}", ",", ":", '"', "\\", " ", "0", "e", "E", "-", "+", ".", "x", "n", "t",
  "\0", "\255", "/", "/*", "//", "*/", "\n", "\f", "\v"}
local function change(s)
  for _ = 1, rand(3) do
    local at, b = rand(#s + 1), pick(junk)
    local how = rand(3)
    if how == 1 then s = s:sub(1, at - 1) .. s:sub(at + 1)
    elseif how == 2 then s = s:sub(1, at - 1) .. b .. s:sub(at)
    else s = s:sub(1, at - 1) .. b .. s:sub(at + 1) end
  end
  return s
end

local function deep()
  local n, close = 990 + rand(20), rand(3)
  local open = rand(2) == 1 and "[" or '{"a":'
  local inner = open == "[" and "]" or "}"
  local s = string.rep(open, n) .. pick{"1", "", "[]", "{}"}
  if close == 1 then s = s .. string.rep(inner, n) elseif close == 2 then s = s .. string.rep(inner, rand(n)) end
  return s
end

-- A long array or object, so that what starts past a size is reached:
-- the step charge every 1,024 tokens, the first pass's lists growing,
-- large tables made at their counted size, duplicate keys among many.
local function long()
  local t = {}
  if rand(2) == 1 then
    for i = 1, 1999 + rand(3000) do t[i] = value(4) end
    return "[" .. table.concat(t, ",") .. "]"
  end
  for i = 1, 999 + rand(2000) do t[i] = '"k' .. rand(i) .. '":' .. value(4) end
  return "{" .. table.concat(t, ",") .. "}"
end

local function text()
  if rand(100) == 1 then
    valid, short_numbers = true, true
    local s = long()
    short_numbers = false
    return rand(3) == 1 and change(s) or s
  end
  local r = rand(20)
  valid = r <= 14
  if r <= 11 then return sp() .. value(1) .. sp() end
  if r <= 14 then return change(value(1)) end
  if r <= 17 then
    local t = {}
    for i = 1, rand(12) do t[i] = rand(2) == 1 and pick(junk) or value(4) end
    return table.concat(t, pick{"", " ", ","})
  end
  if r <= 19 then return sp() .. number() .. sp() end
  return deep()
end

-- Callers in Lua, so that raised errors carry a position.
local function dec(m, s) return m.decode(s) end
local function result(m, s)
  local r = table.pack(pcall(dec, m, s))
  if not r[1] then return "E " .. tostring(r[2]) end
  local out = {}
  for i = 2, r.n do out[#out + 1] = show(r[i]) end
  return table.concat(out, " | ")
end

-- Arguments that are not strings: a number is read as its text, the
-- rest are errors whose messages name the function.
local others = {1, -0.0, 2^63, 1e300, math.mininteger, 0.1, -7, true, false, {}, nil}

-- Settings drawn for a text, four times in ten: the same in a raising
-- module and a safe one, both made by new(), and named in the line.
local function modules()
  local r = rand(10)
  if r > 4 then return json, safe, "" end
  local m, ms = json.new(), safe.new()
  local function each(f) f(m) f(ms) end
  if r == 1 then
    each(function (x) x.decode_invalid_numbers(false) end)
    return m, ms, "strict"
  elseif r == 2 then
    each(function (x) x.decode_allow_comment(true) end)
    return m, ms, "comments"
  elseif r == 3 then
    local d = rand(20)
    each(function (x) x.decode_max_depth(d) end)
    return m, ms, "depth " .. d
  end
  each(function (x) x.decode_array_with_array_mt(true) end)
  return m, ms, "array_mt"
end

-- Comments after some separators and brackets, inside strings too (a
-- different text, valid all the same), and now and then one left open.
local function commented(s)
  s = s:gsub("[,:%[{]", function (c)
    if rand(4) == 1 then return c .. pick{"/* c */", "//c\n", "/**/", " /* , */ ", "/* / * */"} end
  end)
  if rand(10) == 1 then s = s .. pick{"/*", "/", "//", "/* x *"} end
  return s
end

local wide = 0
for i = 1, count do
  local m, ms, label = modules()
  local s = text()
  if rand(3) == 1 then s = commented(s) end
  if rand(50) == 1 then s = others[rand(#others + 1)] end
  local skip = false
  for run in tostring(s):gmatch("%-?%d+") do skip = skip or math.type(tonumber(run)) == "float" end
  if skip then
    wide = wide + 1
  else
    local shown = type(s) == "string" and string.format("%q", s) or show(s)
    local line = table.concat({i, label, shown, result(m, s), result(ms, s)}, "\t")
    -- One line a text: `%q` ends a line inside a string with a backslash.
    print((line:gsub("\n", "n")))
  end
end
print("left out, an integer past 64 bits:", wide)
