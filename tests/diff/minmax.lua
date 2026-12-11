-- math.min and math.max, compared with C Lua by ./run diff: the value
-- chosen and its type, NaN, -0.0, integers at their limits, strings,
-- `__lt`, the messages, and what a metamethod sees of the call.
local function show(v)
  if math.type(v) == "float" then
    if v ~= v then return "nan" end
    if v == 0 then return 1 / v > 0 and "0.0" or "-0.0" end
    return string.format("%.17g float", v)
  end
  if type(v) == "table" then return "table " .. tostring(v.name) end
  return tostring(v) .. " " .. (math.type(v) or type(v))
end
local function try(src)
  local f = assert(load(src, "=minmax"))
  local ok, v = pcall(f)
  print(src, ok and show(v) or "error: " .. tostring(v))
end

for _, fn in ipairs({"max", "min"}) do
  local call = "return math." .. fn
  for _, args in ipairs({
    "()", "(1)", "(1, 2)", "(2, 1)", "(1, 2.0)", "(2, 1.0)", "(1, 1.0)", "(1.0, 1)",
    "(0.0, -0.0)", "(-0.0, 0.0)", "(0, -0.0)", "(-0.0, 0)",
    "(0/0, 1)", "(1, 0/0)", "(1, 0/0, 2)", "(0/0, 1, 2)", "(math.huge, -math.huge)",
    "(math.maxinteger, math.maxinteger + 0.0)", "(math.maxinteger + 0.0, math.maxinteger)",
    "(math.mininteger, math.mininteger + 0.0)", "(math.mininteger + 0.0, math.mininteger)",
    "(2^53, 9007199254740993)", "(9007199254740993, 2^53)", "(math.mininteger, math.maxinteger)",
    "('10', '9')", "('a', 'b', 'ab')", "('10', 2)", "(2, '10')", "(1, 2, 'x')",
    "(nil)", "(1, nil)", "(nil, 1)", "({}, {})", "(true, false)", "(1, print)",
    "(10, 9, 8, 7, 6, 5, 4, 3, 2, 1)", "(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)",
  }) do
    try(call .. args)
  end
  try("local m = math." .. fn .. " return m()")
  try("return select(2, pcall(math." .. fn .. "))")
  try("return select('#', math." .. fn .. "(1, 2, 3))")
  try("local t = {} for i = 1, 10000 do t[i] = i % 977 end return math." .. fn .. "(table.unpack(t))")

  local F = math[fn]
  local function obj(name, lt) return setmetatable({name = name}, {__lt = lt}) end
  local log = {}
  local function logged(x, y) log[#log + 1] = x.name .. "<" .. y.name return false end
  print(fn, "chosen", F(obj("a", logged), obj("b", logged), obj("c", logged)).name, table.concat(log, " "))
  local yes = obj("yes", function() return 1 end)
  print(fn, "truthy", F(yes, obj("other", function() return 1 end)).name)
  print(fn, "number and table", show(F(1, obj("t", function(x) return type(x) == "number" end))))
  print(fn, "error level 2", pcall(F, obj("e", function() error("lt failed", 2) end), obj("e")))
  print(fn, "error value", select(2, pcall(F, obj("e", function() error(log) end), obj("e"))) == log)
  print(fn, "yield", pcall(coroutine.wrap(function()
    return F(obj("y", function() coroutine.yield() return true end), obj("y", function() coroutine.yield() return true end))
  end)))

  -- What a metamethod sees: the call to math.min or math.max itself.
  local seen
  local function look()
    local i = debug.getinfo(2, "nSl")
    seen = table.concat({i.what, i.short_src, i.currentline, tostring(i.name), i.namewhat}, " ")
    return true
  end
  F(obj("i", look), obj("i", look))
  print(fn, "level 2", seen)
  local tb
  local function trace() tb = debug.traceback("", 2) return true end
  F(obj("t", trace), obj("t", trace))
  print(fn, "traceback", (tb:gsub("\n[^\n]*minmax%.lua[^\n]*", "")))
  local i = debug.getinfo(F, "Su")
  print(fn, "getinfo", i.what, i.short_src, i.source, i.linedefined, i.nups, i.nparams, i.isvararg)
end
