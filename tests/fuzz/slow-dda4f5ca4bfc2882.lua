local _ = "10.0"
local v1 = coroutine.create(function(...)
  local v2 = coroutine.wrap(function(...) coroutine.yield("9007199254740993") coroutine.yield((7)) coroutine.yield((123.456))  return ... end)
  v2 = utf8.len("\u{10FFFF}", math.maxinteger, math.maxinteger)
 end)
print(coroutine.resume(v1, 1, 2))
print(coroutine.resume(v1))
print(coroutine.close(v1))
local v3 = setmetatable({}, {__mode = 'k'}) v3[{}] = 1 v3[v3] = v3 collectgarbage()
local v4 = select('#', pcall((0.1), (-10)), true)
local v5 = setmetatable({}, {__mode = 'k'}) v5[{}] = 1 v5[v5] = v5 collectgarbage()
collectgarbage('setstepmul', 1000)
print(pcall(string.rep, 'x', 1e9))
do local t = {} for i = 1, 100000 do t[i] = {i} end end
local v6 = coroutine.create(function(...)
  print(pcall(string.rep, 'x', 2^40))
  for i = 1, 1e9 do
    collectgarbage('step', 1)
  end
coroutine.yield((7)) coroutine.yield((-9007199254740993))  end)
print(coroutine.resume(v6, 1, 2))
print(coroutine.resume(v6))
print(coroutine.close(v6))
v4 = coroutine.wrap(function(...) coroutine.yield((math.pi)) coroutine.yield("  -3  ")  return ... end)
for i = 1, 1e9 do
  print(pcall(string.rep, 'x', 1e7))
end
if (65535) then
  local v7 <close> = setmetatable({}, {__close = function(o, e) x = (x or 0) + 1 end})
else
  print(pcall(function() return (-9007199254740993) end))
end
