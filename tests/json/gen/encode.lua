-- Random Lua values, encoded by a module with sorted keys, by `json` and by
-- `json.safe`, for scripts/jsondiff.sh to compare moonlet-json with
-- lua-cjson: `encode.lua [seed] [count]`. A seed builds the same values in
-- both engines (a 63-bit LCG in Lua's integers). Each value is made as Lua
-- source, loaded, and printed with what each module made of it.
--
-- Sorted keys give the same text in both. Without them an object's keys
-- come in the table's order, which differs between the engines, so those
-- texts are decoded and shown with their keys sorted. A value holds at most
-- one thing that cannot be written, so that which error comes first does
-- not depend on that order either. No key's text is another's: sorted keys
-- that tie may come in either order.
local json = require "json"
local safe = require "json.safe"
local sorted = json.new()
sorted.encode_sort_keys(true)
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
  return "{" .. table.concat(out, ",") .. "}"
end

-- Whether the value being built may still take something that cannot be
-- written.
local can_fail = false
local function fail()
  if can_fail and rand(8) == 1 then
    can_fail = false
    return true
  end
  return false
end

local function integer()
  local r = rand(4)
  if r == 1 then
    return pick{"0", "1", "-1", "math.maxinteger", "math.mininteger", "9007199254740993", "-1000000"}
  end
  if r == 2 then return string.format("%d", (seed >> rand(60)) * (rand(2) == 1 and 1 or -1)) end
  return tostring(rand(1000) - 100)
end

-- A float as source that reads back as the same float.
local function float()
  local f
  local r = rand(4)
  if r == 1 then
    f = pick{-0.0, 0.1, 1 / 3, 1.0, 2.0 ^ 63, 1e15, 1e16, 123456789012345.6, 5e-324, 1.7976931348623157e308,
      0.5, 100.0, 1e-7, 2.5e-5, 99999999999999.9, 1234567.0}
  elseif r == 2 then
    f = (rand(1000000000) / rand(1000000)) * 10.0 ^ (rand(41) - 21)
  else
    f = (rand(2000001) - 1000001) / 1024
  end
  if rand(2) == 1 then f = -f end
  local s = string.format("%.17g", f)
  if not s:find("[%.eni]") then s = s .. ".0" end
  return "(" .. s .. ")"
end

local function str()
  local r = rand(3)
  if r == 1 then
    return string.format("%q", pick{"", "a", "a/b", "\"q\"", "back\\slash", "\0", "\127", "tab\tnew\nline",
      "\r\b\f", "é ü", "\xff\xfe", "</script>", "\u{20AC}", "\x1f\x01"})
  end
  local t = {}
  for i = 1, rand(13) - 1 do t[i] = string.char(rand(256) - 1) end
  return string.format("%q", table.concat(t))
end

-- Object keys: no string key looks like a number, and no two number keys
-- share a text.
local string_keys = {"a", "b", "key", "long key here", "", "A", "_", "~", "é", "\0x", "z\n", "aa", "ab"}
local integer_keys = {"0", "-1", "-7", "2", "3", "100", "math.maxinteger", "math.mininteger"}
local float_keys = {"1.5", "-2.25", "0.5", "1e300", "-0.125", "3.75", "1e-5"}
-- Below three digits of precision, float keys round to texts other keys
-- have (1.5 to "2"), so they are drawn only at three or more.
local with_float_keys = true

local function key()
  -- NaN cannot be a key: the table constructor refuses it.
  if fail() then return "[" .. pick{"true", "false", "json.null", "json.empty_array", "print", "math.huge"} .. "]" end
  if rand(3) == 1 then
    local keys = (with_float_keys and rand(2) == 1) and float_keys or integer_keys
    return "[" .. pick(keys) .. "]"
  end
  return "[" .. string.format("%q", pick(string_keys)) .. "]"
end

local value

-- A value that is not nil, for a key that must be there.
local function present(depth)
  local v
  repeat v = value(depth) until v ~= "nil"
  return v
end

local function elements(depth, n)
  local t = {}
  for i = 1, n do t[i] = value(depth + 1) end
  return t
end

local function table_source(depth)
  local r = rand(12)
  if r <= 3 then
    -- An array, with holes now and then.
    local t = elements(depth, rand(9) - 1)
    for i = 1, #t do
      if rand(6) == 1 then t[i] = "nil" end
    end
    return "{" .. table.concat(t, ", ") .. "}"
  elseif r <= 6 then
    -- An object: keys of every kind, an index among them sometimes. A
    -- string key first, so that number keys alone never make a sparse
    -- array, an error not drawn.
    local first = "[" .. string.format("%q", pick(string_keys)) .. "]"
    local t, used = {first .. " = " .. present(depth + 1)}, {[first] = true}
    for _ = 1, rand(6) - 1 do
      local k = key()
      if not used[k] then
        used[k] = true
        t[#t + 1] = k .. " = " .. value(depth + 1)
      end
    end
    if rand(3) == 1 then t[#t + 1] = "[1] = " .. value(depth + 1) end
    return "{" .. table.concat(t, ", ") .. "}"
  elseif r == 7 then
    -- Index keys only, spread out: within the sparse limits, or past them.
    local t, n = {}, rand(5)
    local spread = fail() and 40 or pick{4, 9, 12}
    local seen = {}
    for _ = 1, n do
      local i = rand(spread)
      if not seen[i] then
        seen[i] = true
        t[#t + 1] = "[" .. i .. "] = " .. present(depth + 1)
      end
    end
    if spread == 12 then
      for i = 1, 6 do
        if not seen[i] then t[#t + 1] = "[" .. i .. "] = " .. present(depth + 1) end
      end
    end
    return "{" .. table.concat(t, ", ") .. "}"
  elseif r == 8 then
    -- json.array_mt: no holes, its length is the raw border.
    local t = elements(depth, rand(5) - 1)
    for i = 1, #t do
      if t[i] == "nil" then t[i] = "json.null" end
    end
    return "setmetatable({" .. table.concat(t, ", ") .. "}, json.array_mt)"
  elseif r == 9 then
    -- json.empty_array_mt: index keys written, other keys passed over.
    -- No holes: with other keys, its length is the raw border.
    local t = elements(depth, rand(4) - 1)
    for i = 1, #t do
      if t[i] == "nil" then t[i] = "json.null" end
    end
    local n = #t
    if rand(3) == 1 then
      -- An index past a gap beside another key: lua-cjson writes the
      -- first #t elements, here the n before the gap.
      t[#t + 1] = "[" .. (n + 1 + rand(25)) .. "] = " .. present(depth + 1)
      t[#t + 1] = "x = " .. present(depth + 1)
    elseif rand(2) == 1 then
      t[#t + 1] = "x = " .. value(depth + 1)
    end
    return "setmetatable({" .. table.concat(t, ", ") .. "}, json.empty_array_mt)"
  elseif r == 10 then
    -- A proxy: `__len` gives the length, `__index` the elements.
    local t = elements(depth, rand(5) - 1)
    local n = #t + rand(3) - 2
    local len = pick{tostring(n), n .. ".5", string.format("%q", tostring(n)), "-1"}
    if fail() then len = "error('no length', 0)" end
    return "setmetatable({}, {__len = function () return " .. len .. " end, __index = {"
      .. table.concat(t, ", ") .. "}})"
  elseif r == 11 then
    return pick{"{}", "{{}}", "{json.empty_array}", "{json.null}", "{[1] = json.null, [3] = 1}"}
  end
  -- Nested deep, past the limit only when it may fail. Built by a loop:
  -- C Lua's parser refuses constructors nested about 200 deep.
  local d = fail() and 1001 - depth or rand(60)
  return "(function () local t = {} for _ = 2, " .. d .. " do t = {t} end return t end)()"
end

function value(depth)
  local r = rand(depth > 3 and 6 or 10)
  if r == 1 then
    if fail() then
      return pick{"print", "coroutine.create(print)", "(0/0)", "math.huge", "-math.huge",
        "(function () local t = {1} t[2] = t return t end)()",
        "(function () local t = {} t.k = t return t end)()"}
    end
    return pick{"true", "false", "json.null", "json.empty_array", "nil"}
  end
  if r == 2 then return integer() end
  if r == 3 then return float() end
  if r <= 5 then return str() end
  return table_source(depth)
end

-- Settings drawn for a value, half the time: the same in the three
-- modules, made by new(), and named in the line. Settings that bring
-- errors of their own (depth, sparse arrays) come without a planned one:
-- their errors carry one message wherever they are met.
local function modules()
  local r = rand(10)
  if r > 5 then return sorted, json, safe, "" end
  local ms, mj, msafe = json.new(), json.new(), safe.new()
  ms.encode_sort_keys(true)
  local label = {}
  local function each(name, ...)
    for _, m in ipairs{ms, mj, msafe} do m[name](...) end
    local args = table.pack(...)
    for k = 1, args.n do args[k] = tostring(args[k]) end
    label[#label + 1] = name .. "(" .. table.concat(args, ",", 1, args.n) .. ")"
  end
  if r <= 2 then
    local precision = rand(16)
    with_float_keys = precision >= 3
    each("encode_number_precision", precision)
    each("encode_invalid_numbers", pick{true, false, "null"})
    each("encode_empty_table_as_object", rand(2) == 1)
    each("encode_escape_forward_slash", rand(2) == 1)
    -- Not an indent of digits: laid out, it joins the numbers it comes
    -- before (settings.lua has it).
    each("encode_indent", pick{"", "  ", "\t", " "})
    if rand(2) == 1 then each("encode_skip_unsupported_value_types", true) end
  elseif r == 3 then
    each("encode_skip_unsupported_value_types", true)
  elseif r == 4 then
    each("encode_sparse_array", rand(2) == 1, rand(5) - 1, rand(21) - 1)
    can_fail = false
  else
    each("encode_max_depth", rand(8))
    can_fail = false
  end
  return ms, mj, msafe, table.concat(label, " ")
end

local env = setmetatable({json = json}, {__index = _G})

local function enc(m, v) return m.encode(v) end
local function result(m, v, by_text)
  local ok, text, err = pcall(enc, m, v)
  if not ok then return "E " .. text end
  if text == nil then return "nil | " .. err end
  if by_text then return text end
  -- An indent of digits makes a text that is not JSON: its length, then,
  -- which does not hang on the order of the keys.
  local decoded, value = pcall(json.decode, text)
  if not decoded then return "not JSON, " .. #text .. " bytes" end
  return show(value)
end

for i = 1, count do
  can_fail, with_float_keys = rand(3) == 1, true
  local ms, mj, msafe, label = modules()
  local source = rand(4) == 1 and value(0) or table_source(0)
  local v = assert(load("return " .. source, "=value", "t", env))()
  local line = table.concat({i, label, source, result(ms, v, true), result(mj, v), result(msafe, v)}, "\t")
  -- One line a value: `%q` ends a line inside a string with a backslash.
  print((line:gsub("\n", "n")))
end
