-- Tracebacks: a stack overflow's handler still runs (room past the limits,
-- as C Lua's ERRORSTACKSIZE); long ones are cut as C Lua cuts them. The
-- number skipped depends on each engine's depth limit, so it is masked.
local function auxy() auxy() end
local function g() collectgarbage("stop") auxy() collectgarbage("restart") end
local _, msg = xpcall(g, debug.traceback)
collectgarbage("restart")
print((msg:gsub("skipping %d+ levels", "skipping N levels")))
local function deep(n) if n == 0 then return debug.traceback("deep", 1) end return (deep(n - 1)) end
for _, n in ipairs{18, 19, 20, 21, 22, 40} do print(deep(n)) end
print(select(2, xpcall(function() local function r() return 1 + r() end return r() end, function(m) return "handled: " .. m end)))
-- Tracebacks: tail calls, method/field/upvalue names, metamethods, errors leaving a wrapped coroutine.
local function tb2(src)
  local f = assert(load(src, "=s"))
  local _, m = xpcall(f, debug.traceback)
  print((m:gsub("\n[^\n]*tb_probe.lua[^\n]*", ""):gsub("\n%s*%[C%]: in %?", "")))
end
tb2("local function a() error('x') end local function b() a() end b()")
tb2("local function a() error('x') end local function b() return a() end b()")
tb2("local t = {} function t.f() error('y') end function t:m() t.f() end t:m()")
tb2("g = function() local x = nil + 1 end local function h() g() end h()")
tb2("local u = function() error('z') end local function w() local r = u() return r end w()")
tb2("local function a(n) if n == 0 then error('deep') end return a(n - 1) end a(3)")
tb2("local function a(n) if n == 0 then error('deep') end local r = a(n - 1) return r end a(30)")
tb2("local mt = {__index = function(t, k) error('idx') end} local o = setmetatable({}, mt) local function f() return o.x + 1 end f()")
tb2("local co = coroutine.wrap(function() error('in co') end) co()")
tb2("local t = setmetatable({}, {__add = function() error('add') end}) local function f() return t + 1 end f()")
tb2("string.rep()")
tb2("local function f() string.rep() end f()")
tb2("pcall(error) error('e')")
local co = coroutine.wrap(function() error("in co") end)
local function f() co() end
print(select(2, xpcall(f, debug.traceback)))
local co2 = coroutine.wrap(function() local x = nil + 1 end)
print(select(2, xpcall(function() co2() end, debug.traceback)))
local co3 = coroutine.wrap(function() coroutine.yield(1) error("later") end)
co3()
print(select(2, xpcall(function() co3() end, debug.traceback)))
