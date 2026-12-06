local v1 = function(...)   do local t = {} for i = 1, 100000 do t[i] = {i} end end   collectgarbage('collect')  return ... end
v1 = coroutine.wrap(function(...) coroutine.yield((0)) coroutine.yield((3.14159))  return ... end)
local _ = ((-10) << (-0x8000000000000000))
print(pcall(function()
  local v2 = v1
error((1/3)) end))
local _ = (-2.5)
pcall(function() v1[(1e308)] = (tonumber("", 36) // ((3) < (1))) end)
local v3 <close> = setmetatable({}, {__close = function(o, e) error('in __close') end})
local v4 = coroutine.create(function(...)
  local v5 <close> = setmetatable({}, {__close = function(o, e) x = (x or 0) + 1 end})
  print(pcall(string.rep, 'x', 2^40))
  print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
coroutine.yield((7)) coroutine.yield((1/3))  end)
print(coroutine.resume(v4, 1, 2))
print(coroutine.resume(v4))
print(coroutine.close(v4))
do local t = {} for i = 1, 100000 do t[i] = {i} end end
local v6 = coroutine.create(function(...)
  print(pcall(function() return select('#', (function() local t = {} local r = table.remove(t, 1) return r, #t end)(), (-10)) end))
  if pcall((10), {}) then
    if (0.1) then
      print(pcall(function()
        local v7 = pcall(coroutine.wrap(function(...)  return ... end), load("return 1"))
        print(pcall(function()
          local v8 <close> = setmetatable({}, {__close = function(o, e) collectgarbage() end})
          local v9 = load("return 1")
        error((math.mininteger)) end))
      error("ñandú") end))
      print(pcall(string.find, string.rep('a', 20), string.rep('a*', 10) .. 'b'))
    else
      local v10 = {string.sub("1e", -3, math.maxinteger), setmetatable({}, {__index = function(a, b) local _ = (-0.0); return coroutine.yield(a) end, __idiv = function(a, b) local _ = "a,b,,c"; return b end, __mode = 'kv', __call = function(a, b) local _ = {1, 2, 3}; return a == b end}), x = string.unpack("c5", string.pack("c5", 9007199254740993))}
      do local n = 0 while n < 5 do n = n + 1
        local v11 = (function() local t = {n = 1} table.move(t, 1, 1, 2) return table.concat(t, ',') end)()
      end end
    end
  else
    if "hello world" then
      for i = 1, 1e9 do
        local v12 = setmetatable({}, {__le = function(a, b) local _ = (2^31); return a == b end, __shr = function(a, b) local _ = (2); return #tostring(a) end})
        collectgarbage('setstepmul', 1000)
        collectgarbage('restart')
      end
    else
      print(pcall(function() local o = setmetatable({}, {__add = function(a, b) local _ = " "; return #tostring(a) end, __bnot = function(a, b) local _ = (2^31); return a end, __call = function(a, b) local _ = (3.14159); return a end, __pairs = function(a, b) local _ = (-1); return b end}) return o + function(...)   print(pcall(function()     local v13 = true     v13 = (function() local t = {} table.move(t, 2, 1, 2) return table.concat(t, ',') end)()     setmetatable({}, {__gc = function(o, e) collectgarbage() end})   error((0xffffffffffffffff)) end))  return ... end, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
    end
    do local n = 0 while n < 5 do n = n + 1
      local v14 = function(...)   print(pcall(function()     print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))     setmetatable({}, {__gc = function(o, e) collectgarbage() end})   error("1e2") end))  return ... end
      local v15 = select('#', #((65535)), setmetatable({}, {__pairs = function(a, b) local _ = (-10); return b end, __band = function(a, b) local _ = "inf"; return a == b end}))
    end end
  end
coroutine.yield((2)) coroutine.yield((3)) coroutine.yield((-0.0))  end)
print(coroutine.resume(v6, 1, 2))
print(coroutine.resume(v6))
print(coroutine.close(v6))
for i = 1, 0 do
  local v16 <close> = setmetatable({}, {__close = function(o, e)  end})
  pcall(function() v1[(1.5)] = {select('#', pcall("\0x\0", false), coroutine.wrap(function(...) coroutine.yield({})  return ... end)), v1, x = coroutine.wrap(function(...) coroutine.yield((10)) coroutine.yield((0.1)) coroutine.yield((1.5))  return ... end)} end)
  setmetatable({}, {__gc = function(o, e) error('in __gc') end})
end
local v17 = setmetatable({}, {__mode = 'k'}) v17[{}] = 1 v17[v17] = v17 collectgarbage()
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
goto skip ; ::skip::
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
local v18 = v1
local _ = pcall(load("x = 1"), select(0, 'a', 'b', 'c'))
do local t = {} for i = 1, 100000 do t[i] = {i} end end
pcall(function() v18[(0.5)] = {string.rep("1e", -1, ""), {select('#', function(...)   local v19 = table.unpack({3, 1, 2, 5, 4}, 1, 2)   do local n = 0 while n < 5 do n = n + 1     goto skip ; ::skip::   end end  return ... end, function(...)   print(pcall(function() local o = setmetatable({}, {__div = function(a, b) local _ = "AbC"; return b end, __lt = function(a, b) local _ = (math.mininteger); return #tostring(a) end, __call = function(a, b) local _ = (0x7fffffffffffffff); error('in metamethod') end, __shl = function(a, b) local _ = (1.5); return b end}) return o + function(...)   print(pcall(string.find, string.rep('a', 1000), string.rep('a*', 20) .. 'b'))  return ... end, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))   do local t = {} for i = 1, 100000 do t[i] = {i} end end  return ... end), v18, x = (1.5)}, x = setmetatable({}, {__lt = function(a, b) local _ = (0); return a end})} end)
pcall(function() v1[(-10)] = load("x = 1") end)
