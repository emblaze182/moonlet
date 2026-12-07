-- The debug library: what it answers, the same as C Lua. This file
-- checks line numbers: keep its lines where they are.
-- (`return (f())`, in parentheses, is not a tail call.)

local function check(t, want)
  for k, v in pairs(want) do
    assert(t[k] == v, string.format("%s: got %s, want %s", k, tostring(t[k]), tostring(v)))
  end
end

-- A level: position, name, kind of name.
local function where(level) return (debug.getinfo(level, "Slnu")) end
local function named() return (where(2)) end
check(named(), {name = "named", namewhat = "local", what = "Lua", currentline = 13,
  linedefined = 13, lastlinedefined = 13, nups = 1, nparams = 0, isvararg = false})
function Global() return (where(2)) end
check(Global(), {name = "Global", namewhat = "global"})
local obj = {}
function obj:m() return (where(2)) end
function obj.f() return (where(2)) end
check(obj:m(), {name = "m", namewhat = "method", nparams = 1})
check(obj.f(), {name = "f", namewhat = "field"})
local function up() return (where(2)) end
check((function() return (up()) end)(), {name = "up", namewhat = "upvalue"})

-- The main chunk, C functions, level 0, levels out of range.
check(debug.getinfo(1, "Sl"), {what = "main", linedefined = 0, currentline = 27})
check(debug.getinfo(print), {what = "C", source = "=[C]", short_src = "[C]",
  currentline = -1, linedefined = -1, nparams = 0, isvararg = true, func = print})
check(debug.getinfo(0, "nS"), {what = "C", name = "getinfo"})
assert(debug.getinfo(1000) == nil and debug.getinfo(-1) == nil)

-- Through pcall: a C level between, and no name past it.
local function inner() return (debug.getinfo(1, "n")), (debug.getinfo(2, "S")), (debug.getinfo(3, "Sl")) end
local _, i, a, b = pcall(inner)
check(i, {name = nil, namewhat = ""})
check(a, {what = "C"})
check(b, {what = "main", currentline = 35})

-- Metamethods and iterators.
local mt = setmetatable({}, {__index = function() return (debug.getinfo(1, "n")) end})
check(mt.x, {name = "index", namewhat = "metamethod"})
for info in function(_, prev) if not prev then return (debug.getinfo(1, "n")) end end do
  check(info, {name = "for iterator", namewhat = "for iterator"})
end

-- Chunk names.
local f = load("return (debug.getinfo(1, 'S'))", "=modname")
check(f(), {source = "=modname", short_src = "modname", what = "main"})
f = load("return (debug.getinfo(1, 'S'))", "@dir/file.lua")
check(f(), {source = "@dir/file.lua", short_src = "dir/file.lua"})
local g = load("local x = 1\nreturn function(a, ...)\n  return x\nend\n", "chunk")()
check(debug.getinfo(g, "Su"), {source = "chunk", short_src = '[string "chunk"]',
  linedefined = 2, lastlinedefined = 4, nups = 1, nparams = 1, isvararg = true})
assert(debug.getinfo(g, "L").activelines[3])

-- Options.
assert(not pcall(debug.getinfo, 1, ">S"))
assert(not pcall(debug.getinfo, 1, "X"))
assert(not pcall(debug.getinfo, "x"))
check(debug.getinfo(1, "t"), {istailcall = false})

-- Reached by a tail call: marked, and no name (its caller is gone).
local function tailed() return (debug.getinfo(1, "nt")) end
local function starts() return tailed() end
check(starts(), {istailcall = true, namewhat = ""})
assert(starts().name == nil)
local function plain() local i = debug.getinfo(1, "nt") return i end
check(plain(), {istailcall = false, name = "plain", namewhat = "local"})

-- A coroutine's own stack, seen from outside.
local co = coroutine.create(function() coroutine.yield() end)
coroutine.resume(co)
check(debug.getinfo(co, 1, "S"), {what = "Lua"})
assert(debug.getinfo(co, 2) == nil)

-- os.setlocale knows "C" alone.
assert(os.setlocale() == "C" and os.setlocale("C") == "C" and os.setlocale("xx_YY") == nil)

print("OK")
-- The debug library: upvalues, metatables of every type, the registry.
do
local function show(...) local t = table.pack(...) for i = 1, t.n do local v = t[i] t[i] = type(v) == "table" and "tbl" or type(v) == "function" and "fn" or type(v) == "thread" and "co" or tostring(v) end return t.n .. ":" .. table.concat(t, ",", 1, t.n) end
local a, b = 1, 2
local function f() return a + b end
local function g() return b end
print(show(debug.getupvalue(f, 1)), show(debug.getupvalue(f, 2)), show(debug.getupvalue(f, 3)), show(debug.getupvalue(f, 0)), show(debug.getupvalue(f, -1)))
print(show(debug.getupvalue(print, 1)), show(debug.getupvalue(string.gmatch("ab", "."), 1)), show(debug.getupvalue(string.gmatch("ab", "."), 2)))
print(show(debug.getupvalue(load("return x"), 1)), show(debug.getupvalue(coroutine.wrap(print), 1)))
print(show(debug.setupvalue(f, 1, 10)), f(), a, show(debug.setupvalue(f, 3, 0)), show(debug.setupvalue(print, 1, 0)))
print(debug.upvalueid(f, 2) == debug.upvalueid(g, 1), debug.upvalueid(f, 1) == debug.upvalueid(g, 1), debug.upvalueid(f, 3), debug.upvalueid(print, 1))
print(debug.upvalueid(string.gmatch("x", "x"), 1) ~= nil, debug.upvalueid(coroutine.wrap(print), 1) ~= nil, debug.upvalueid(coroutine.wrap(print), 2))
debug.upvaluejoin(f, 1, g, 1) print(f(), debug.upvalueid(f, 1) == debug.upvalueid(g, 1))
b = 5 print(f(), g())
for _, args in ipairs{{f, 3, g, 1}, {f, 1, g, 3}, {f, 0, g, 1}, {print, 1, g, 1}, {{}, 1, g, 1}, {f, 1, print, 1}, {f, "x", g, 1}, {f, 1.5, g, 1}} do
  print(select(2, pcall(debug.upvaluejoin, table.unpack(args))))
end
for _, args in ipairs{{}, {f}, {f, "x"}, {1, 1}} do print(select(2, pcall(debug.getupvalue, table.unpack(args)))) end
for _, args in ipairs{{f, 1}, {}, {1, 1}, {f, "x", 1}} do print(select(2, pcall(debug.setupvalue, table.unpack(args)))) end
for _, args in ipairs{{f}, {1, 1}, {f, "y"}} do print(select(2, pcall(debug.upvalueid, table.unpack(args)))) end
local up = 0 local co = coroutine.create(function() local x = 7 local function h() return x end coroutine.yield(h) end)
local _, h = coroutine.resume(co) print(show(debug.getupvalue(h, 1)), show(debug.setupvalue(h, 1, 8)), h())
print(pcall(debug.getupvalue, {}, 1))
print(pcall(debug.setupvalue, 5, 1, 2))
end
do
local mt = {__index = function(a, b) return a + b end, __len = function(x) return math.floor(x) end}
print(debug.setmetatable(10, mt) == 10, getmetatable(-2) == mt, (10)[3], (10)["3"], #3.45, debug.getmetatable(1.5) == mt)
debug.setmetatable(23, nil) print(getmetatable(-2), pcall(function() return (10)[3] end))
debug.setmetatable(true, mt) print(getmetatable(false) == mt)
mt.__index = function(a, b) return a or b end print((true)[false], (false)[false])
debug.setmetatable(false, nil) print(getmetatable(true))
debug.setmetatable(nil, mt) print(getmetatable(nil) == mt)
mt.__add = function(a, b) return (a or 1) + (b or 2) end print(10 + nil, nil + 23, nil + nil)
debug.setmetatable(nil, nil) print(getmetatable(nil))
local fm = {__index = function(f, k) return k .. "!" end, __call = nil, __concat = function(a, b) return "cat" end, __name = "Fun"}
debug.setmetatable(print, fm) print((print).x, getmetatable(print) == fm, print .. 1, 1 .. print, pcall(function() return print < print end))
print(pcall(function() return #print end))
debug.setmetatable(print, nil)
local cm = {__tostring = function() return "a thread" end} debug.setmetatable(coroutine.create(print), cm) print(tostring(coroutine.create(print)), getmetatable(coroutine.running()) == cm) debug.setmetatable(coroutine.running(), nil)
local p = setmetatable({}, {__metatable = "locked"}) print(getmetatable(p), debug.getmetatable(p).__metatable, pcall(setmetatable, p, {}))
debug.setmetatable(p, {__index = function() return 1 end}) print(p.x, type(getmetatable(p)))
local sm = getmetatable("") print(debug.getmetatable("") == sm, debug.setmetatable("x", sm) == "x")
print(pcall(debug.setmetatable, 1, 2), pcall(debug.setmetatable, 1), pcall(debug.getmetatable))
local g = setmetatable({}, {__gc = function() print("gc ran") end}) local t2 = {} debug.setmetatable(t2, {__gc = function() print("gc2 ran") end}) g, t2 = nil, nil collectgarbage() collectgarbage()
debug.setmetatable(10, {__name = "Num"}) print(pcall(function() return {} < 1 end), pcall(string.rep, 1, {}), pcall(function() local x = 5 return x.y.z end)) debug.setmetatable(10, nil)
end
do
local r = debug.getregistry()
print(type(r), r == debug.getregistry(), r[2] == _G, r._LOADED.string == string, r._LOADED._G == _G, r._LOADED.debug == debug, r._LOADED.math == math, r._LOADED.table == table, r._LOADED.coroutine == coroutine, r._LOADED.os == os, r._LOADED.utf8 == utf8, type(r[1]), r[1] == coroutine.running())
end
do
print(debug.getuservalue({}), select("#", debug.getuservalue(1)), debug.getuservalue(nil, 2), pcall(debug.getuservalue, 1, "x"))
print(pcall(debug.setuservalue, {}, 1), pcall(debug.setuservalue, 1, 2, "x"), pcall(debug.setuservalue))
end
do
local function show(...) local t = table.pack(...) for i = 1, t.n do local v = t[i] t[i] = type(v) == "table" and "tbl" or type(v) == "function" and "fn" or type(v) == "thread" and "co" or tostring(v) end return t.n .. ":" .. table.concat(t, ",", 1, t.n) end
local function locals(level) local t = {} for i = 1, 20 do local name, v = debug.getlocal(level + 1, i) if not name then break end t[#t + 1] = name .. "=" .. (type(v) == "table" and "tbl" or type(v) == "function" and "fn" or tostring(v)) end return table.concat(t, " ") end
local function f(a, b, ...)
  local c = 3
  do local d = 4 print("in do:", locals(1)) end
  local k <const> = 9
  local e = k
  print("after:", locals(1))
  print("varargs:", show(debug.getlocal(1, -1)), show(debug.getlocal(1, -2)), show(debug.getlocal(1, -3)))
  for i = 1, 2 do if i == 2 then print("numfor:", locals(1)) end end
  for kk, vv in pairs({x = 1}) do print("genfor:", locals(1)) end
  return c
end
f(1, 2, "v1", "v2")
print(debug.getlocal(f, 1), debug.getlocal(f, 2), debug.getlocal(f, 3), debug.getlocal(print, 1), debug.getlocal(f, -1))
local function g() local x = 1 local y = 2 print(show(debug.setlocal(1, 1, 10)), show(debug.setlocal(1, 2, 20)), show(debug.setlocal(1, 9, 0)), x, y) end g()
print(pcall(debug.getlocal, 100, 1)) print(pcall(debug.setlocal, 100, 1, 1)) print(pcall(debug.getlocal, 1)) print(pcall(debug.setlocal, 1, 1)) print(pcall(debug.getlocal, "x", 1))
print(show(debug.getlocal(0, 1)), show(debug.getlocal(0, 2)), show(debug.getlocal(0, 3)))
local co = coroutine.create(function(p) local q = p * 2 coroutine.yield() return q end)
coroutine.resume(co, 21)
print(show(debug.getlocal(co, 1, 1)), show(debug.getlocal(co, 1, 2)), show(debug.getlocal(co, 1, 3)), pcall(debug.getlocal, co, 5, 1))
print(show(debug.setlocal(co, 1, 2, 99)), select(2, coroutine.resume(co)))
local function h() local function inner() end local t = 1 print("localfunc:", locals(1)) end h()
local function tmp() local a = 1 print("temps:", show(debug.getlocal(1, 2)), show(debug.getlocal(1, 3))) end tmp()
end
-- Hooks (debug.sethook, gethook): line traces, call and return events, counts, library functions, coroutines, errors and yields in hooks.
do
local function trace(s, mask, count)
  local t = {}
  local f = load(s)
  debug.sethook(function(e, l) t[#t + 1] = l and (e .. l) or e end, mask, count)
  local ok, err = pcall(f)
  debug.sethook()
  return table.concat(t, " ") .. (ok and "" or (" !" .. tostring(err)))
end
print(1, trace("if\nmath.sin(1)\nthen\n  a=1\nelse\n  a=2\nend\n", "l"))
print(2, trace("local function foo()\nend\nfoo()\nA = 1\nA = 2\nA = 3\n", "l"))
print(3, trace("--\nif nil then\n  a=1\nelse\n  a=2\nend\n", "l"))
print(4, trace("a=1\nrepeat\n  a=a+1\nuntil a==3\n", "l"))
print(5, trace(" do\n  return\nend\n", "l"))
print(6, trace("local a\na=1\nwhile a<=3 do\n  a=a+1\nend\n", "l"))
print(7, trace("while math.sin(1) do\n  if math.sin(1)\n  then break\n  end\nend\na=1", "l"))
print(8, trace("for i=1,3 do\n  a=i\nend\n", "l"))
print(9, trace("for i,v in pairs{'a','b'} do\n  a=tostring(i) .. v\nend\n", "l"))
print(10, trace("for i=1,4 do a=1 end", "l"))
print(11, trace("local t = {}\nt.x = 1\nlocal function g(a, b)\n  return a + b\nend\nlocal y = g(1, 2)\nreturn y", "crl"))
print(12, trace("local s = 0\nfor i = 1, 10 do s = s + i end\nreturn s", "", 1))
print(13, trace("local x = 1\nlocal y = 2\nreturn x + y", "l", 2))
print(14, trace("print('x')\nlocal t = setmetatable({}, {__index = function(t, k) return k end})\nreturn t.foo", "cr"))
print(15, trace("error('boom')", "cr"))
print(16, trace("local function f(...) return ... end\nreturn f(1, 2, 3)", "crl"))
print(17, trace("local function f(n) if n > 0 then return f(n - 1) end return 0 end\nreturn f(2)", "cr"))
-- A variable assigned with a field of it, over several lines: its copy is on its own line.
print(18, trace("local a, b = {}, nil\nb,\na.x,\na\n= a,\n10, 20\nreturn b.x", "l"))
local up = "local a, b = {}, nil\nlocal function f()\n  b,\n  a.x,\n  a\n  = a,\n  10, 20\nend\nf()\nreturn b.x"
print(19, trace(up, "l"))
print(20, trace(up, "", 1))
do
  local log = {}
  debug.sethook(function(e, l)
    local info = debug.getinfo(2, "nSl")
    log[#log + 1] = e .. ":" .. tostring(info.name) .. ":" .. info.what .. ":" .. tostring(info.currentline)
  end, "cr")
  local x = math.max(1, 2)
  debug.sethook()
  print(18, table.concat(log, " "))
end
do
  local count = 0
  local function f()
    count = count + 1
    local info = debug.getinfo(1, "n")
    local tb = debug.traceback("tb", 1)
    return info.namewhat .. "/" .. tostring(info.name) .. "/" .. tb:gsub("\n[^\n]*%[C%][^\n]*", ""):gsub("\t", " ")
  end
  local r
  debug.sethook(function() r = r or f() end, "l")
  local a = 0
  debug.sethook()
  print(19, count, (r:gsub("hook_probe.lua", "X")))
end
do
  local inp, out
  local on = false
  local function hook(event)
    if not on then return end
    local ar = debug.getinfo(2, "ruS")
    local t = {}
    for i = ar.ftransfer, ar.ftransfer + ar.ntransfer - 1 do
      local _, v = debug.getlocal(2, i)
      t[#t + 1] = tostring(v)
    end
    if event == "return" then out = table.concat(t, ",") else inp = table.concat(t, ",") end
  end
  debug.sethook(hook, "cr")
  on = true; math.sin(3); on = false
  print(20, inp, out)
  on = true; select(2, 10, 20, 30, 40); on = false
  print(21, inp, out)
  local function foo (a, ...) return ... end
  local function foo1 () on = not on; return foo(20, 10, 0) end
  foo1(); on = false
  print(22, inp, out)
  debug.sethook()
end
do
  local a = 0
  debug.sethook(function (e) a=a+1 end, "", 1)
  a=0; for i=1,1000 do end
  local n1 = a
  debug.sethook(function (e) a=a+1 end, "", 4)
  a=0; for i=1,1000 do end
  local n2 = a
  local f,m,c = debug.gethook()
  debug.sethook()
  print(23, n1, n2, m, c, debug.gethook())
end
do
  debug.sethook(print, "", 2^24 - 1)
  print(24, select(2, debug.gethook()), select(3, debug.gethook()), select("#", debug.gethook()))
  debug.sethook(print, "")
  print(25, debug.gethook(), select("#", debug.gethook()))
  debug.sethook()
  print(26, getmetatable(debug.getregistry()._HOOKKEY).__mode)
end
do
  local co = coroutine.create(function (x)
    local a = 1
    coroutine.yield(debug.getinfo(1, "l"))
    coroutine.yield(debug.getinfo(1, "l").currentline)
    return a
  end)
  local tr = {}
  local foo = function (e, l) tr[#tr + 1] = e .. (l or "") end
  debug.sethook(co, foo, "lcr")
  local _, l = coroutine.resume(co, 10)
  print(27, table.concat(tr, " "), debug.gethook(co) == foo, debug.gethook())
  coroutine.resume(co)
  coroutine.resume(co)
  print(28, table.concat(tr, " "))
end
do
  local trace = {}
  local co = coroutine.wrap(function() local x = 1 coroutine.yield(x) return 2 end)
  local function dotrace(e) trace[#trace + 1] = e end
  local th = coroutine.create(function() co() co() end)
  debug.sethook(th, dotrace, "clr")
  repeat until not coroutine.resume(th)
  print(29, table.concat(trace, " "))
end
do
  -- hook errors and pcall
  debug.sethook(function(e, l) if l == 3 then error("in hook") end end, "l")
  local ok, err = pcall(load("local a = 1\nlocal b = 2\nlocal c = 3\nreturn a"))
  debug.sethook()
  print(30, ok, err, debug.gethook())
  -- yield inside a hook
  local co = coroutine.create(function()
    debug.sethook(function() coroutine.yield() end, "l")
    local x = 1
    return x
  end)
  print(31, coroutine.resume(co))
  debug.sethook()
  -- coroutine.yield as the hook itself
  co = coroutine.create(function()
    debug.sethook(coroutine.yield, "l")
    local x = 1
    return x
  end)
  print(32, coroutine.resume(co))
  debug.sethook()
end
do
  -- sethook inside hooks; dostring in hooks; errors caught inside hooks
  local X
  local a = {}
  function a:f (a, b, ...) local arg = {...}; local c = 13 end
  debug.sethook(function (e)
    load("XX = 12")()
    local ok = pcall(load("a='joao'+1"))
    debug.sethook(function (e, l)
      local f,m,c = debug.gethook()
      debug.sethook(nil)
      X = {e, l == debug.getinfo(2, "l").currentline, m, c, debug.getlocal(2, 1), debug.getlocal(2, 2)}
    end, "l")
  end, "c")
  a:f(1,2,3,4,5)
  print(33, XX, X[1], X[2], X[3], X[4], X[5], X[7], debug.gethook())
  XX = nil
end
do
  local res = {}
  local function g(x) return x end
  debug.sethook(function(e) res[#res + 1] = e end, "cr")
  local t = {pcall(g, 1)}
  local s = tostring(12)
  debug.sethook()
  print(34, table.concat(res, " "))
end
print(35, pcall(debug.sethook, 1))
print(36, pcall(debug.sethook, 1, "l"))
print(37, pcall(debug.sethook, print, {}))
print(38, debug.gethook(coroutine.create(print)))
local co = coroutine.create(function() return debug.gethook() end)
debug.sethook(function() end, "l", 5)
local co2 = coroutine.create(function() return debug.gethook() end)
debug.sethook()
print(39, coroutine.resume(co))
print(40, coroutine.resume(co2))
end

-- A break or a goto out of blocks with variables to close closes where it
-- lands (the loop's end, the label), as C Lua decides it: by what the
-- blocks it leaves hold by their end (a variable to close, or a captured
-- one, may come after the jump), and by registers (a constant has none).
-- The line hook sees that close.
do
  local env = {obj = function() return setmetatable({}, {__close = function() end}) end, ipairs = ipairs}
  local cases = {
    "for i = 1, 2 do\n  do\n    local x = 1\n    do break end\n    local c <close> = obj()\n  end\nend\nlocal y = 2",
    "for i = 1, 2 do\n  do\n    local x = 1\n    do break end\n    local z = 2\n    g = function() return z end\n  end\nend\nlocal y = 2",
    "for i = 1, 2 do\n  do\n    local k <const> = 1\n    do break end\n    local c <close> = obj()\n  end\nend\nlocal y = 2",
    "for i = 1, 2 do\n  do\n    do break end\n    local c <close> = obj()\n  end\nend\nlocal y = 2",
    "for i = 1, 3 do\n  local x = i\n  if i == 2 then break end\n  local c <close> = obj()\nend\nlocal y = 2",
    "local i = 0\nwhile i < 5 do\n  i = i + 1\n  if i > 2 then\n    break\n  end\n  local c <close> = obj()\nend\nlocal y = 2",
    "local i = 0\nrepeat\n  i = i + 1\n  local x = i\n  if i > 2 then break end\n  local c <close> = obj()\nuntil i > 5\nlocal y = 2",
    "for _, v in ipairs({1, 2, 3}) do\n  local x = v\n  if v == 2 then break end\n  local c <close> = obj()\nend\nlocal y = 2",
    "for i = 1, 2 do\n  local x = i\n  for j = 1, 2 do\n    local w = j\n    if j == 1 then break end\n    local c <close> = obj()\n  end\nend\nlocal y = 2",
    "for i = 1, 2 do\n  local c <close> = obj()\n  do\n    local x = 1\n    if x then break end\n  end\nend\nlocal y = 2",
    "do\n  local k <const> = 1\n  goto out\n  local c <close> = obj()\nend\n::out::\nlocal y = 2",
    "do\n  local x = 1\n  goto out\n  local z = 2\n  g = function() return z end\nend\n::out::\nlocal y = 2",
    "do\n  local k <const> = 1\n  goto out\n  local z = 2\n  g = function() return z end\nend\n::out::\nlocal y = 2",
    "while true do\n  local k <const> = 3\n  if k then break end\n  local z = 2\n  g = function() return z end\nend\nlocal y = 2",
    "for i = 1, 2 do\n  if i == 1 then\n    break\n  end\n  local c <close> = obj()\nend\nlocal y = 2",
    "for _, v in ipairs({1, 2}) do\n  do\n    if v then break end\n  end\n  local c <close> = obj()\nend\nlocal y = 2",
  }
  for i, src in ipairs(cases) do
    local f = assert(load(src, "=s", "t", env))
    local t = {}
    debug.sethook(function(_, l)
      if debug.getinfo(2, "S").short_src == "s" then t[#t + 1] = l end
    end, "l")
    local ok = pcall(f)
    debug.sethook()
    print(40 + i, ok, table.concat(t, " "))
  end
end

-- Call, line and return events of vararg functions, whose start moves
-- their arguments (C Lua's VARARGPREP): the call event comes after it, at
-- the first instruction's line, and the start itself makes no line event.
-- A loaded chunk takes varargs too.
do
  local out = {}
  local function v(a, ...)
    local n = select("#", ...)
    return a, n
  end
  local function w(...) return ... end
  local function x(a, b, c, d, e, ...)
    return e, select("#", ...)
  end
  local g = load("local a, b = ...\nreturn a, b", "=chunk")
  debug.sethook(function(e, l)
    local i = debug.getinfo(2, "Sl")
    if i.what ~= "C" then out[#out + 1] = e .. ":" .. tostring(l or i.currentline) end
  end, "crl")
  local r = { v(1, 2, 3) }
  r[#r + 1] = select("#", w(4, 5))
  r[#r + 1] = select(2, v())
  r[#r + 1] = x(1, 2, 3, 4, 5, 6, 7)
  r[#r + 1] = g(8, 9)
  debug.sethook()
  print(table.concat(r, " "))
  print(table.concat(out, " "))
end
