print(pcall(function() local o = setmetatable({}, {__bnot = function(a, b) local _ = (-10); return b end, __concat = function(a, b) local _ = (-10); return a == b end}) return o + load("goto l; ::l::"), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
local v1 = setmetatable({}, {__mode = 'k'}) v1[{}] = 1 v1[v1] = v1 collectgarbage()
print(pcall(string.rep, 'x', 2^40))
print(xpcall(function() return 1 end, function(m) return debug.traceback(m) end))
local _ = "10"
print(pcall(function() return (2) end))
local v2 <close> = setmetatable({}, {__close = function(o, e) x = (x or 0) + 1 end})
setmetatable({}, {__gc = function(o, e) error('in __gc') end})
local _ = {load("local t <close> = nil"), load("return ..."), x = coroutine.wrap(function(...) coroutine.yield((5e-324)) coroutine.yield(nil) coroutine.yield((9007199254740993))  return ... end)}
do local n = 0 while n < 5 do n = n + 1
  local v3 = coroutine.create(function(...)
    print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
    do local n = 0 while n < 5 do n = n + 1
      local v4 <close> = setmetatable({}, {__close = function(o, e) collectgarbage() end})
      print(xpcall(function() local x = nil + 1 end, function(m) return debug.traceback(m) end))
    end end
  coroutine.yield((2))  end)
  print(coroutine.resume(v3, 1, 2))
  print(coroutine.resume(v3))
  print(coroutine.close(v3))
end end
print(pcall(function()
  local v5 = coroutine.create(function(...)
    setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})
  coroutine.yield((1e15))  end)
  print(coroutine.resume(v5, 1, 2))
  print(coroutine.resume(v5))
  print(coroutine.close(v5))
error(false) end))
local _ = pcall(select('#', pcall((function() local t = {n = 1} table.sort(t) return table.concat(t, ',') end)(), (255)), {table.concat({1, 2, 3}, '', 2, 2), {1, 2, 3}, x = "  -3  "}), {load("local t <close> = nil"), load("error('in load')"), x = setmetatable({}, {__gc = function(a, b) local _ = (0.5); return #tostring(a) end, __close = function(a, b) local _ = "0x"; collectgarbage() end, __tostring = function(a, b) local _ = (1); return #tostring(a) end})})
local v6 = {select('#', coroutine.wrap(function(...)  return ... end), (1e16)), coroutine.wrap(function(...) coroutine.yield((2))  return ... end), x = load("return ...")}
local v7 = (65535)
local v8 = setmetatable({}, {__mode = 'k'}) v8[{}] = 1 v8[v8] = v8 collectgarbage()
if select('#', select('#', setmetatable({}, {__eq = function(a, b) local _ = (-1); return b end, __unm = function(a, b) local _ = (0x10); return #tostring(a) end, __gc = function(a, b) local _ = "10"; return b end}), setmetatable({}, {__metatable = 'X', __le = function(a, b) local _ = "\255\128"; return a end, __gc = function(a, b) local _ = (255); error('in metamethod') end})), table.concat({}, 1, 1, -1)) then
  local v9 = coroutine.create(function(...)
    local v10 = load("local a <const> = 1; return a")
    local v11 <close> = setmetatable({}, {__close = function(o, e)  end})
    print(pcall(function() return (1.5) end))
  coroutine.yield((2^53)) coroutine.yield((-0.0))  end)
  print(coroutine.resume(v9, 1, 2))
  print(coroutine.resume(v9))
  print(coroutine.close(v9))
else
  local v12 = coroutine.wrap(function(...) coroutine.yield((1e15))  return ... end)
end
local v13 = coroutine.create(function(...)
  print(pcall(function() local o = setmetatable({}, {__mode = 'k'}) return o + "ñandú", o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
  v6 = coroutine.wrap(function(...)  return ... end)
coroutine.yield("\255\128") coroutine.yield((1e-7))  end)
print(coroutine.resume(v13, 1, 2))
print(coroutine.resume(v13))
print(coroutine.close(v13))
