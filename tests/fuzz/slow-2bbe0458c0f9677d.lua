local v1 = load("local t <close> = nil")
print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
local v2 = coroutine.create(function(...)
  local v3 = utf8.char(0x10FFFF, 228)
  local v4 = string.byte("inf", 2, 0)
coroutine.yield((0)) coroutine.yield((1e16)) coroutine.yield({1, 2, 3})  end)
print(coroutine.resume(v2, 1, 2))
print(coroutine.resume(v2))
print(coroutine.close(v2))
print(pcall(string.rep, 'x', 1e7))
goto skip ; ::skip::
local v5 = pcall((-0x8000000000000000), {setmetatable({}, {__band = function(a, b) local _ = (1e-7); return #tostring(a) end, __mode = 'kv'}), load("return function() end"), x = pcall(v1, setmetatable({}, {__gc = function(a, b) local _ = (-math.huge); return #tostring(a) end}))})
for i = 1, 10 do
  local v6 = coroutine.wrap(function(...) coroutine.yield((10))  return ... end)
end
collectgarbage('isrunning')
do local t = {} for i = 1, 100000 do t[i] = {i} end end
do local n = 0 while n < 5 do n = n + 1
  local v7 = coroutine.create(function(...)
    print(pcall(string.rep, 'x', 1e6))
    print(pcall(function() local o = setmetatable({}, {__add = function(a, b) local _ = "nan"; return #tostring(a) end, __shl = function(a, b) local _ = (65535); error('in metamethod') end, __gc = function(a, b) local _ = true; return coroutine.yield(a) end, __bnot = function(a, b) local _ = (1e-308); collectgarbage() end}) return o + function(...)   local _ = coroutine.wrap(function(...) coroutine.yield((7)) coroutine.yield((math.huge))  return ... end)  return ... end, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
   end)
  print(coroutine.resume(v7, 1, 2))
  print(coroutine.resume(v7))
  print(coroutine.close(v7))
end end
for i = 1, -1 do
  print(xpcall(function() local x = nil + 1 end, function(m) return debug.traceback(m) end))
end
for i = 1, 1e9 do
  local v8 = setmetatable({}, {__mode = 'k'}) v8[{}] = 1 v8[v8] = v8 collectgarbage()
end
local v9 = {select('#', (function() local t = {1, 2, 3} table.insert(t, 0, 'x') return table.concat(t, ',') end)(), (math.mininteger)), utf8.codepoint("hello world", 2, -1), x = (9007199254740993)}
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
print(pcall(function()
  pcall(function() v5[(0xffffffffffffffff)] = select('#', coroutine.wrap(function(...) coroutine.yield((0.0)) coroutine.yield((3.14159)) coroutine.yield((2^53+0.0))  return ... end), select('#', tonumber("nan", 2), v1)) end)
  v9 = v5
  print(pcall(string.rep, 'x', 1e6))
error(true) end))
print(pcall(function()
  local v10 <close> = endsetmetatable({}, {__close = function(o, e) collectgarbage() end})
  goto skip ; ::skip::
  local v11 <close> = setmetatable({}, {__close = function(o, e)  end})
error((math.mininteger)) end))
local v12 = {}
print(xpcall(function() return 1 end, function(m) return debug.traceback(m) end))
do local t = {} for i = 1, 100000 do t[i] = {i} end end
