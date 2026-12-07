local v1 = pcall({function(...)   local v2 = load("return ...")   local v3 = coroutine.create(function(...)     local v4 = coroutine.wrap(function(...) coroutine.yield((2^53))  return ... end)   coroutine.yield((math.mininteger)) coroutine.yield((-2^63)) coroutine.yield((-2^63))  end)   print(coroutine.resume(v3, 1, 2))   print(coroutine.resume(v3))   print(coroutine.close(v3))  return ... end, coroutine.wrap(function(...) coroutine.yield((-2.5))  return ... end), x = pcall(function(...)   print(pcall(string.rep, 'x', 2^40))   do local n = 0 while n < 5 do n = n + 1     print(pcall(string.rep, 'x', -1))   end end  return ... end, (1e-308))}, nil)
pcall(function() v1[(3)] = pcall((math.pi), "0x7fffffffffffffff") end)
print(pcall(string.rep, 'x', -1))
print(pcall(function()
  print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
  local v5 = string.format("%q", (1e16))
error((2^31)) end))
pcall(function() v1["hello world"] = function(...)   print(pcall(function() local o = setmetatable({}, {__index = function(a, b) local _ = "1.5"; return a end, __shr = function(a, b) local _ = "0x7fffffffffffffff"; return coroutine.yield(a) end, __pow = function(a, b) local _ = "\u{10FFFF}"; return b end}) return o + load("goto l; ::l::"), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))   print(pcall(string.find, string.rep('a', 40), string.rep('a*', 10) .. 'b'))  return ... end end)
pcall(function() v1[false] = setmetatable({}, {__index = function(a, b) local _ = (math.pi); return #tostring(a) end, __shl = function(a, b) local _ = (0.0); return a end, __metatable = 'X'}) end)
pcall(function() v1[(2^31)] = (65535) end)
local _ = (function() local t = {n = 1} table.move(t, 2, 3, 1) return table.concat(t, ',') end)()
do local t = {} for i = 1, 100000 do t[i] = {i} end end
print(pcall(string.rep, 'x', 1e7))
local v6 = setmetatable({}, {__bnot = function(a, b) local _ = (3.14159); return a == b end})
pcall(function() v6["9007199254740993"] = (2) end)
local v7 = "%d%%"
for i = 1, 10 do
  print(pcall(function()
    setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})
  error((2^63)) end))
end
print(pcall(string.rep, 'x', 1e6))
print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
do local n = 0 while n < 5 do n = n + 1
  print(pcall(function() local function nest(n) if n <= 0 then  debug.traceback('x') end return select(2, pcall(nest, n - 1)) end return #nest(2) end))
  print(pcall(function() local o = setmetatable({}, {__idiv = function(a, b) local _ = "\u{10FFFF}"; return b end, __le = function(a, b) local _ = "abc"; return coroutine.yield(a) end}) return o + {nil, coroutine.wrap(function(...) coroutine.yield((1000)) coroutine.yield((-0.0)) coroutine.yield((math.huge))  return ... end), x = (0x10)}, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
end end
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
for i = 1, 100 do
  local v8 = "1e2"
  local v9 = string.unpack("c5", string.pack("cµ", 0x10))
end
do local t = {} for i = 1, 100000 do t[i] = {i} end end
