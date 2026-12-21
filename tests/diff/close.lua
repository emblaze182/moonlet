-- __close when errors unwind, and when coroutines are closed.
local function closer(name, log)
  return setmetatable({}, {__close = function(_, err)
    log[#log + 1] = name .. "(" .. tostring(err) .. ")"
  end})
end

-- An error closes the variables it unwinds past, last first, each with it.
local log = {}
print(pcall(function()
  local a <close> = closer("a", log)
  do
    local b <close> = closer("b", log)
    error("boom", 0)
  end
end))
print(table.concat(log, " "))

-- A __close that fails replaces the error; the others still run.
log = {}
print(pcall(function()
  local a <close> = closer("a", log)
  local b <close> = setmetatable({}, {__close = function(_, err)
    log[#log + 1] = "b(" .. tostring(err) .. ")"
    error("from b", 0)
  end})
  local c <close> = closer("c", log)
  error("first", 0)
end))
print(table.concat(log, " "))

-- xpcall: the handler runs first; __close gets what it returned.
log = {}
print(xpcall(function()
  local a <close> = closer("a", log)
  error("raw", 0)
end, function(m) log[#log + 1] = "handler(" .. m .. ")"; return "handled " .. m end))
print(table.concat(log, " "))

-- Errors deep in calls, across frames.
log = {}
local function deep(n)
  local x <close> = closer("d" .. n, log)
  if n == 0 then error("bottom", 0) end
  deep(n - 1)
end
print(pcall(deep, 3))
print(table.concat(log, " "))

-- A coroutine killed by an error does not close its variables...
log = {}
local co = coroutine.create(function()
  local x <close> = closer("x", log)
  error("in co", 0)
end)
print(coroutine.resume(co))
print("before close:", #log, coroutine.status(co))
-- ...until it is closed, with the error.
print(coroutine.close(co))
print(table.concat(log, " "))
print("again:", coroutine.close(co))

-- A suspended coroutine closes its variables with nil.
log = {}
co = coroutine.create(function()
  local x <close> = closer("x", log)
  local y <close> = closer("y", log)
  coroutine.yield(1)
end)
print(coroutine.resume(co))
print(coroutine.close(co), coroutine.status(co))
print(table.concat(log, " "))

-- A __close that fails while a coroutine is closed.
co = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function() error("close failed", 0) end})
  coroutine.yield()
end)
coroutine.resume(co)
print(coroutine.close(co))

-- A __close runs in the coroutine: closing it again from there fails.
co = coroutine.create(function()
  local x <close> = setmetatable({}, {__close = function()
    print("running:", coroutine.running() == co, coroutine.status(co))
    print(pcall(coroutine.close, co))
  end})
  coroutine.yield()
end)
coroutine.resume(co)
print(coroutine.close(co))

-- A wrap function closes its coroutine after an error, then raises it.
log = {}
local f = coroutine.wrap(function()
  local x <close> = closer("w", log)
  error("wrapped", 0)
end)
print(pcall(f))
print(table.concat(log, " "))

-- pcall inside the coroutine still catches, closing on the way.
log = {}
co = coroutine.wrap(function()
  print(pcall(function()
    local x <close> = closer("inner", log)
    error("caught inside", 0)
  end))
  return "done"
end)
print(co(), table.concat(log, " "))

-- A non-string error, and an error object that is a table.
log = {}
local e = {}
print(select(2, pcall(function()
  local a <close> = closer("t", log)
  error(e)
end)) == e, log[1]:sub(1, 8))
-- From locals.lua and coroutine.lua: tracebacks through __close, closes that cannot be called (normally and while unwinding), closes that yield, yield as every metamethod (all as C Lua).
do
local function func2close(f) return setmetatable({}, {__close = f}) end
local function foo(...)
  local x123 <close> = func2close(function() error("@x123") end)
end
print(select(2, xpcall(foo, debug.traceback)))
local function bar()
  local x123 <close> = func2close(function() error("@b") end)
end
print(select(2, xpcall(bar, debug.traceback)))
local function baz()
  do local x <close> = func2close(function() error("@c") end) end
  return 1
end
print(select(2, xpcall(baz, debug.traceback)))
end
do
local function foo()
  local xyz <close> = setmetatable({}, {__close = print})
  getmetatable(xyz).__close = nil
end
print(pcall(foo))
local function bar()
  do local xyz <close> = setmetatable({}, {__close = print}) getmetatable(xyz).__close = 4 end
  return 1
end
print(pcall(bar))
local function baz()
  local a1 <close> = setmetatable({}, {__close = function(_, m) print("a1 got", m) end})
  local a2 <close> = setmetatable({}, {__close = print})
  getmetatable(a2).__close = 4
  error("E")
end
print(pcall(baz))
end
do
local function func2close(f) return setmetatable({}, {__close = f}) end
local co = coroutine.wrap(function()
  local x <close> = func2close(function() coroutine.yield("x") end)
  return pcall(function()
    local y <close> = func2close(function() coroutine.yield("y") end)
    return 10, 20, 30
  end)
end)
print(co()) print(co()) print(co())
local co2 = coroutine.wrap(function()
  local y <close> = func2close(function() coroutine.yield("y") end)
  return 10, 20, 30
end)
print(co2()) print(co2())
local co3 = coroutine.wrap(function()
  do local z <close> = func2close(function() coroutine.yield("z") end) end
  return 1, 2
end)
print(co3()) print(co3())
local function f()
  local y <close> = func2close(function() coroutine.yield("y") end)
  return 10, 20, 30
end
local co4 = coroutine.wrap(function() return f() end)
print(co4()) print(co4())
local co5 = coroutine.wrap(function() local a, b, c = f() return a, b, c end)
print(co5()) print(co5())
end
do
local function func2close(f) return setmetatable({}, {__close = f}) end
local function show(...) local t = table.pack(...) for i = 1, t.n do t[i] = type(t[i]) == "table" and "obj" or tostring(t[i]) end return t.n .. ": " .. table.concat(t, " ", 1, t.n) end
local function foo() local x <close> = func2close(coroutine.yield) return table.unpack{10, x, 30} end
local co = coroutine.wrap(foo) print(show(co())) print(show(co()))
local function bar() local x <close> = func2close(coroutine.yield) return end
co = coroutine.wrap(bar) print(show(co())) print(show(co()))
local function baz() local x <close> = func2close(coroutine.yield) return 1, 2 end
co = coroutine.wrap(baz) print(show(co())) print(show(co()))
local function qux() do local x <close> = func2close(coroutine.yield) end return "after" end
co = coroutine.wrap(qux) print(show(co())) print(show(co()))
end
do
local function show(...) local t = table.pack(...) for i = 1, t.n do t[i] = type(t[i]) == "table" and "obj" or tostring(t[i]) end return t.n .. ": " .. table.concat(t, " ", 1, t.n) end
local mt = {__index = coroutine.yield, __newindex = coroutine.yield, __add = coroutine.yield, __concat = coroutine.yield,
  __eq = coroutine.yield, __lt = coroutine.yield, __len = coroutine.yield, __call = coroutine.yield, __unm = coroutine.yield}
local cases = {
  function(o) return o.x end, function(o) o.y = 5 return "set" end, function(o) return o + 1 end, function(o) return o .. "s" end,
  function(o) return o == setmetatable({}, mt) end, function(o) return o < o end, function(o) return #o end, function(o) return o(1, 2) end,
  function(o) return -o end,
}
for i, f in ipairs(cases) do
  local co = coroutine.wrap(function() local o = setmetatable({}, mt) return "done", f(o) end)
  print(i, show(co()), show(co("r1", "r2")))
end
end

-- A closer can start a second unwind, yield, then replace the first
-- error. Each handler sees only the errors that reach its own call.
do
  local calls = 0
  local function outer(e) calls = calls + 1 return "outer " .. e end
  local function inner(e) return "inner " .. e end
  local function fail()
    local x <close> = setmetatable({}, {__close = function(_, e)
      print("closing", e)
      print(xpcall(error, inner, "nested", 0))
      coroutine.yield("waiting")
      error("replacement", 0)
    end})
    error("original", 0)
  end
  local co = coroutine.create(function() return xpcall(fail, outer) end)
  print(coroutine.resume(co))
  collectgarbage()
  print(coroutine.resume(co))
  print("outer calls", calls)
end
