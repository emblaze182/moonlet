-- Where a coroutine may yield, as in C Lua 5.4: through pcall, xpcall,
-- __pairs and metamethods run by Lua code, but not through library
-- functions that call Lua (table.sort, gsub, tostring, ...), whose callers
-- get "attempt to yield across a C-call boundary". Every yield here is
-- inside a coroutine of its own (tests/pausing.rs runs this file in one).

local function try(name, f)
  local co = coroutine.create(f)
  local ok, v = coroutine.resume(co)
  print(name, ok, coroutine.status(co), v)
end
local Y = coroutine.yield

-- Refused.
try("sort cmp", function() table.sort({3, 1, 2}, function(a, b) Y() return a < b end) end)
try("sort __lt", function()
  local mt = {__lt = function(a, b) Y() return a.v < b.v end}
  table.sort({setmetatable({v = 2}, mt), setmetatable({v = 1}, mt)})
end)
try("gsub fn", function() return (string.gsub("abc", "%w", function(c) Y() return c end)) end)
try("gsub __index", function() return (string.gsub("abc", "%w", setmetatable({}, {__index = function() Y() end}))) end)
try("tostring", function() return tostring(setmetatable({}, {__tostring = function() Y() return "x" end})) end)
try("format %s", function() return string.format("%s", setmetatable({}, {__tostring = function() Y() return "x" end})) end)
try("print", function() print(setmetatable({}, {__tostring = function() Y() return "x" end})) end)
try("concat", function() return table.concat(setmetatable({}, {__index = function() Y() return "x" end, __len = function() return 2 end})) end)
try("insert", function() table.insert(setmetatable({}, {__len = function() Y() return 0 end}), 1) end)
try("remove", function() table.remove(setmetatable({}, {__len = function() return 1 end, __index = function() Y() end}), 1) end)
try("move", function() table.move(setmetatable({}, {__index = function() Y() end}), 1, 1, 1, {}) end)
try("unpack", function() return table.unpack(setmetatable({}, {__index = function() Y() end}), 1, 2) end)
try("ipairs", function() for _ in ipairs(setmetatable({}, {__index = function(_, i) if i < 2 then Y() return i end end})) do end end)
try("xpcall handler", function() return xpcall(error, function() Y() end) end)
-- load's reader: load catches the error and returns it.
try("load reader", function()
  local f, msg = load(function() Y() end)
  return tostring(f) .. " " .. msg
end)

-- Allowed.
try("pcall", function() return pcall(Y) end)
try("xpcall body", function() return xpcall(Y, print) end)
try("__pairs", function() for _ in pairs(setmetatable({}, {__pairs = function() Y() return next, {}, nil end})) do end end)
try("__index from Lua", function() return setmetatable({}, {__index = function() Y() return 1 end}).x end)
try("__concat", function() return setmetatable({}, {__concat = function() Y() return "c" end}) .. "x" end)
try("__close", function() local x <close> = setmetatable({}, {__close = function() Y() end}) end)
try("__close on error", function()
  return pcall(function() local x <close> = setmetatable({}, {__close = function() Y() end}) error("e") end)
end)
-- A coroutine inside a sort comparator yields to its own resumer.
try("coroutine in sort", function()
  table.sort({3, 1, 2}, function(a, b) coroutine.wrap(function() Y(1) end)() return a < b end)
  return "sorted"
end)
try("pcall in sort", function()
  table.sort({3, 1, 2}, function(a, b) local ok = pcall(Y) return not ok and a < b end)
  return "sorted"
end)

-- load returns its reader's errors.
local f, msg = load(function() error("boom", 0) end)
print(f, msg:match("^boom"))
print(pcall(load, function() return {} end))
local n = 0
print(load(function() n = n + 1 if n == 1 then return "return 1 +" end end))
