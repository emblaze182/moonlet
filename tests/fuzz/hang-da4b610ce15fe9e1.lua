local v1 = select('#', 'a', 'b', 'c')
if coroutine.wrap(function(...) coroutine.yield((255)) coroutine.yield((1/3)) coroutine.yield((math.huge))  return ... end) then
  do local t = {} for i = 1, 100000 do t[i] = {i} end end
else
  print(pcall(function()
    pcall(function() v1[(9007199254740993)] = setmetatable({}, {__concat = function(a, b) local _ = "-0"; error('in metamethod') end, __le = function(a, b) local _ = (1/3); return coroutine.yield(a) end, __metatable = 'X'}) end)
    print(pcall(string.rep, 'x', 1e9))
  error({}) end))
end
setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})
local v2 = pcall(coroutine.wrap(function(...) coroutine.yield((-1e100)) coroutine.yield((1000)) coroutine.yield((1000))  return ... end), (-2.5))
print(pcall(function() local o = setmetatable({}, {__tostring = function(a, b) local _ = (-2^63); return a == b end, __bor = function(a, b) local _ = (3.14159); return b end}) return o + function(...)   local v3 <close> = setmetatable({}, {__close = function(o, e)  end})   do local t = {} for i = 1, 100000 do t[i] = {i} end end  return ... end, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
for i = 1, 1e9 do
  pcall(function() v2[(-10)] = pcall(pcall(load("return function() end"), coroutine.wrap(function(...)  return ... end)), pcall(utf8.codepoint("inf", 1, -1), (0x10))) end)
end
if (2^53) then
  local _ = (1.5)
else
  print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
end
if (10) then
  print(pcall(string.find, string.rep('a', 40), string.rep('a*', 30) .. 'b'))
  local v4 = load("goto l; ::l::")
else
  local _ = "1e"
end
