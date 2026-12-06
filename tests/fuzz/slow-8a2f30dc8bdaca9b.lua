for i = 1, 1e9 do
  print(pcall(function() return {select('#', -((0x10)), coroutine.wrap(function(...)  return ... end)), "0x7fffffffffffffff", x = (function() local t = {'a', 'b', 'c', 'd'} local r = table.remove(t, -1) return r, #t end)()} end))
end
print(xpcall(function() return 1 end, function(m) return debug.traceback(m) end))
local v1 = coroutine.create(function(...)
  print(pcall(string.find, string.rep('a', 1000), string.rep('a*', 10) .. 'b'))
  print(pcall(function() local o = setmetatable({}, {__mul = function(a, b) local _ = (0xffffffffffffffff); return b end, __mode = 'kv', __name = 'X'}) return o + "1e", o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
coroutine.yield((0x10)) coroutine.yield((255)) coroutine.yield("\255\128")  end)
print(coroutine.resume(v1, 1, 2))
print(coroutine.resume(v1))
print(coroutine.close(v1))
do local t = {} for i = 1, 100000 do t[i] = {i} end end
if {(function() local t = {n = 1} table.sort(t) return table.concat(t, ',') end)(), select('#', tonumber("\u{10FFFF}", 2), function(...)   local _ = {string.format("[%E]", "0x7fffffffffffffff"), (math.mininteger), x = function(...)   collectgarbage('restart')  return ... end}  return ... end), x = function(...)   collectgarbage('generational')   print(pcall(function() return table.concat({1, 2, 3}, ',', 1, 2) end))  return ... end} then
  print(pcall(string.rep, 'x', 1e7))
else
  local v2 = setmetatable({}, {__mode = 'k'}) v2[{}] = 1 v2[v2] = v2 collectgarbage()
end
print(pcall(function() return {(5e-324), {(2^63), pcall((1000), select(-3, 'a', 'b', 'c')), x = select('#', (function() local t = {} for a, b in string.gmatch(" ", "()") do t[#t+1] = tostring(a) .. tostring(b) end return table.concat(t, '|') end)(), (math.mininteger))}, x = (math.huge)} end))
goto skip ; ::skip::
print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
print(xpcall(function() return 1 end, function(m) return debug.traceback(m) end))
do local t = {} for i = 1, 100000 do t[i] = {i} end end
local _ = setmetatable({}, {__add = function(a, b) local _ = "a,b,,c"; return a == b end})
local v3 = setmetatable({}, {__mode = 'k'}) v3[{}] = 1 v3[v3] = v3 collectgarbage()
local v4 <close> = setmetatable({}, {__close = function(o, e) x = (x or 0) + 1 end})
print(pcall(function()
  print(pcall(string.rep, 'x', 1e6))
error((256)) end))
local v5 = {"AbC", (7), x = pcall("  -3  ", string.sub("0x7fffffffffffffff", 0, 0))}
local v6 = coroutine.create(function(...)
  print(pcall(function() return load("return ...") end))
 end)
print(coroutine.resume(v6, 1, 2))
print(coroutine.resume(v6))
print(coroutine.close(v6))
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
do local n = 0 while n < 5 do n = n + 1
  print(xpcall(function() local x = nil + 1 end, function(m) return debug.traceback(m) end))
  print(pcall(string.find, string.rep('a', 40), string.rep('a*', 10) .. 'b'))
end end
print(pcall(function() local o = setmetatable({}, {__shr = function(a, b) local _ = (1e15); return #tostring(a) end}) return o + "abc", o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
print(pcall(function() local o = setmetatable({}, {__eq = function(a, b) local _ = (1e-308); collectgarbage() end, __mul = function(a, b) local _ = (0x7fffffffffffffff); collectgarbage() end}) return o + v5, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
print(pcall(function() return select('#', {(function() local t = {'a', 'b', 'c', 'd'} local r = table.remove(t, -1) return r, #t end)(), setmetatable({}, {__bxor = function(a, b) local _ = (255); return coroutine.yield(a) end, __band = function(a, b) local _ = "10.0"; collectgarbage() end, __call = function(a, b) local _ = (2^53); return a end, __index = function(a, b) local _ = (0); error('in metamethod') end}), x = (3)}, string.byte("1e", -3, 100)) end))
