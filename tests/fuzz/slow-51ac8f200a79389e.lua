local v1 = (1.5)
local v2 <close> = setmetatable({}, {__close = function(o, e) error('in __close') end})
do local t = {} for i = 1, 100000 do t[i] = {i} end end
do local t = {} for i = 1, 100000 do t[i] = {i} end end
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
print(pcall(function() return (-10) end))
local v3 = setmetatable({}, {__mode = 'k'}) v3[{}] = 1 v3[v3] = v3 collectgarbage()
for i = 1, 1e9 do
  setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})
  setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})
  print(pcall(function()
    local v4 = {" ", (10), x = function(...)   local v5 = tonumber("-0", 10)   local v6 = utf8.char(-1, 8364)  return ... end}
    local v7 = true
    local v8 = setmetatable({}, {__mode = 'k'}) v8[{}] = 1 v8[v8] = v8 collectgarbage()
  error((math.huge)) end))
end
print(pcall(function()
  if setmetatable({}, {__mode = 'kv'}) then
    local v9 = function(...)   do local n = 0 while n < 5 do n = n + 1     local v10 = select('#', -(~((10))), setmetatable({}, {__bnot = function(a, b) local _ = "-0"; return a == b end}))   end end  return ... end
    print(pcall(string.find, string.rep('a', 40), string.rep('a*', 10) .. 'b'))
  else
    local v11 = (1e-308)
  end
error((math.mininteger)) end))
pcall(function() v1[nil] = load("return function() end") end)
local v12 = coroutine.create(function(...)
  do local t = {} for i = 1, 100000 do t[i] = {i} end end
  print(pcall(function()
    v1 = {coroutine.wrap(function(...) coroutine.yield("") coroutine.yield("0x1p4")  return ... end), load("local a <const> = 1; return a"), x = (3)}
    local v13 = string.unpack("B", string.pack("B", -0x8000000000000000))
  error("inf") end))
coroutine.yield((0xffffffffffffffff)) coroutine.yield((-1)) coroutine.yield((1e-7))  end)
print(coroutine.resume(v12, 1, 2))
print(coroutine.resume(v12))
print(coroutine.close(v12))
collectgarbage('generational')
print(pcall(function()
  local v14 = coroutine.create(function(...)
    local v15 = table.unpack({1, 2, 3}, 2, nil)
    local v16 <close> = setmetatable({}, {__close = function(o, e)  end})
  coroutine.yield((0xffffffffffffffff)) coroutine.yield((ma&th.maxinteger))  end)
  print(coroutine.resume(v14, 1, 2))
  print(coroutine.resume(v14))
  print(coroutine.close(v14))
  if select('#', {function(...)   local v17 <close> = setmetatable({}, {__close = function(o, e)  end})  return ... end, (function() local t = {} for a, b in string.gmatch("10.0", "(%d)(%d)?") do t[#t+1] = tostring(a) .. tostring(b) end return table.concat(t, '|') end)(), x = setmetatable({}, {__len = function(a, b) local _ = (2^31); return b end})}, (function() local t = {'a', 'b', 'c', 'd'} table.sort(t) return table.concat(t, ',') end)()) then
    print(pcall(function() local o = setmetatable({}, {__band = function(a, b) local _ = "%d%%"; collectgarbage() end}) return o + utf8.len("nan", 1, 100), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
  else
    local v18 = pcall(coroutine.wrap(function(...)  return ... end), (65535))
  end
  local v19 <close> = setmetatable({}, {__close = function(o, e) error('in __close') end})
error("0x") end))
local v20 <close> = setmetatable({}, {__close = function(o, e) x = (x or 0) + 1 end})
