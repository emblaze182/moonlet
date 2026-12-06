for i = 1, 100 do
  setmetatable({}, {__gc = function(o, e) error('in __gc') end})
  local v1 = select('#', (1/3), select('#', nil, table.unpack({1, 2, 3}, -1, nil)))
  local v2 = setmetatable({}, {__mode = 'k'}) v2[{}] = 1 v2[v2] = v2 collectgarbage()
end
goto skip ; ::skip::
print(pcall(function()
  print(xpcall(function() local x = nil + 1 end, function(m) return debug.traceback(m) end))
  local _ = math.ult("1.5", (2^53+0.0))
  print(pcall(function()
    for i = 1, 100 do
      local v3 = load("x = 1")
      print(pcall(function() return string.upper(" 0x1F "), string.lower(" 0x1F "), string.reverse(" 0x1F "), #" 0x1F " end))
    end
    local _ = "\255\128"
  error({1, 2, 3}) end))
error(nil) end))
print(pcall(function()
  print(pcall(string.rep, 'x', 2^40))
  local v4 <close> = setmetatable({}, {__close = function(o, e) collectgarbage() end})
error("ñandú") end))
print(xpcall(function() local x = nil + 1 end, function(m) return debug.traceback(m) end))
if "0x7fffffffffffffff" then
  if pcall(setmetatable({}, {__close = function(a, b) local _ = (7); return a end, __mod = function(a, b) local _ = (-10); return b end, __div = function(a, b) local _ = (0x7fffffffffffffff); return coroutine.yield(a) end, __metatable = 'X'}), "\255\128") then
    local v5 = setmetatable({}, {__mode = 'k'}) v5[{}] = 1 v5[v5] = v5 collectgarbage()
  else
    if coroutine.wrap(function(...)  return ... end) then
      if (-1) then
        local v6 = pcall({"\255\128", (function() local t = {'a', 'b', 'c', 'd'} table.sort(t, function(a, b) return a > b end) return table.concat(t, ',') end)(), x = pcall({string.upper("9007199254740993"), string.lower("9007199254740993"), string.reverse("9007199254740993"), #"9007199254740993", {{1, 2, 3}, (function() local t = {'a', 'b', 'c', 'd'} table.move(t, 1, 1, 2) return table.concat(t, ',') end)(), x = string.gsub(" 0x1F ", "(.)%1", {a=1}, -1)}, x = load("return 1")}, "  -3  ")}, (0.0))
        if pcall((function() local t = {n = 1} table.move(t, 2, 3, 1) return table.concat(t, ',') end)(), function(...)   collectgarbage('restart')  return ... end) then
          print(pcall(string.rep, 'x', -1))
          v6 = string.char(97.0, 66)
        else
          print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
        end
      else
        collectgarbage('setpause', 100)
        do local t = {} for i = 1, 100000 do t[i] = {i} end end
      end
      local v7 = setmetatable({}, {__mode = 'k'}) v7[{}] = 1 v7[v7] = v7 collectgarbage()
    else
      local v8 = setmetatable({}, {__mode = 'k'}) v8[{}] = 1 v8[v8] = v8 collectgarbage()
      do local t = {} for i = 1, 100000 do t[i] = {i} end end
    end
  end
  local v9 = (-math.huge)
else
  local v10 = coroutine.create(function(...)
    print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
    local _ = pcall(select('#', tonumber("  -3  ", 10), "1.5"), table.concat({'a', 'b', 'c', 'd'}, 1, 0, 2))
    do local n = 0 while n < 5 do n = n + 1
      print(pcall(string.rep, 'x', 1e6))
      collectgarbage('step', 0)
    end end
   end)
  print(coroutine.resume(v10, 1, 2))
  print(coroutine.resume(v10))
  print(coroutine.close(v10))
  local v11 = coroutine.create(function(...)
    for i = 1, 10 do
      do local n = 0 while n < 5 do n = n + 1
        print(pcall(string.find, string.rep('a', 20), string.rep('a*', 10) .. 'b'))
      end end
      for i = 1, 0 do
        do local t = {} for i = 1, 100000 do t[i] = {i} end end
        do local t = {} for i = 1, 100000 do t[i] = {i} end end
      end
      local v12 = {}
    end
    do local n = 0 while n < 5 do n = n + 1
      if select(1, 'a', 'b', 'c') then
        collectgarbage('count')
        local _ = {coroutine.wrap(function(...) coroutine.yield((123.456)) coroutine.yield((1e-7))  return ... end), pcall(true, function(...)   do local t = {} for i = 1, 100000 do t[i] = {i} end end   print(pcall(string.find, string.rep('a', 40), string.rep('a*', 20) .. 'b'))  return ... end), x = {1, 2, 3}}
      else
        local v13 = coroutine.wrap(function(...) coroutine.yield({1, 2, 3}) coroutine.yield("inf")  return ... end)
      end
      print(pcall(string.rep, 'x', -1))
    end end
    print(pcall(function() return (1/3) end))
  coroutine.yield("1e") coroutine.yield((-2.5))  end)
  print(coroutine.resume(v11, 1, 2))
  print(coroutine.resume(v11))
  print(coroutine.close(v11))
end
if {select('#', (-0x8000000000000000), string.char(65, 10)), coroutine.wrap(function(...) coroutine.yield((7))  return ... end), x = function(...)   local v14 = load("x = 1")   local v15 <close> = setmetatable({}, {__close = function(o, e) collectgarbage() end})  return ... end} then
  print(pcall(function() return (7) end))
  local _ = coroutine.wrap(function(...) coroutine.yield((1e-7))  return ... end)
else
  local _ = tonumber("hello world", 16)
end
print(pcall(string.rep, 'x', 1e6))
do local n = 0 while n < 5 do n = n + 1
  print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
end end
local _ = coroutine.wrap(function(...) coroutine.yield({1, 2, 3}) coroutine.yield((2^31))  return ... end)
do local t = {} for i = 1, 100000 do t[i] = {i} end end
local _ = (-0.0)
local v16 = function(...)   local v17 = "1.5"  return ... end
print(pcall(function()
  if select('#', (0.5), (1000)) then
    for i = 1, -1 do
      print(pcall(function() local o = setmetatable({}, {__bnot = function(a, b) local _ = (0); return #tostring(a) end}) return o + (9007199254740993), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
      collectgarbage('setpause', 100)
    end
    if select(-1, 'a', 'b', 'c') then
      local v18 = coroutine.create(function(...)
        print(pcall(function() local o = setmetatable({}, {__newindex = function(a, b) local _ = (1/3); error('in metamethod') end, __div = function(a, b) local _ = (3); return b end, __name = 'X'}) return o + (9007199254740993), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
      coroutine.yield((9007199254740993))  end)
      print(coroutine.resume(v18, 1, 2))
      print(coroutine.resume(v18))
      print(coroutine.close(v18))
    else
      local v19 = function(...)   local v20 = setmetatable({}, {__mode = 'k'}) v20[{}] = 1 v20[v20] = v20 collectgarbage()   for i = 1, 0 do     local v21 = "\0x\0"     if setmetatable({}, {__lt = function(a, b) local _ = (2); return a == b end, __add = function(a, b) local _ = (2^31); collectgarbage() end}) then       goto skip ; ::skip::     else       print(pcall(string.find, string.rep('a', 40), string.rep('a*', 10) .. 'b'))     end     do local t = {} for i = 1, 100000 do t[i] = {i} end end   end  return ... end
      for i = 1, 0 do
        local v22 = setmetatable({}, {__mode = 'k'}) v22[{}] = 1 v22[v22] = v22 collectgarbage()
        local v23 = {1, 2, 3}
        local v24 = "0x1p4"
      end
    end
  else
    local v25 = function(...)   local v26 <close> = setmetatable({}, {__close = function(o, e) error('in __close') end})  return ... end
  end
  goto skip ; ::skip::
  do local t = {} for i = 1, 100000 do t[i] = {i} end end
error((65535)) end))
print(xpcall(function() return 1 end, function(m) return debug.traceback(m) end))
setmetatable({}, {__gc = function(o, e)  end})
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
local v27 = coroutine.create(function(...)
  collectgarbage('generational')
  for i = 1, 1e9 do
    print(pcall(function() local o = setmetatable({}, {__idiv = function(a, b) local _ = (1.5); return a end, __bxor = function(a, b) local _ = (1/3); return b end}) return o + pcall(coroutine.wrap(function(...)  return ... end), "inf"), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))
    local v28 = utf8.codepoint("10.0", -3, 1)
  end
 end)
print(coroutine.resume(v27, 1, 2))
print(coroutine.resume(v27))
print(coroutine.close(v27))
print(pcall(function() return true end))
local v29 = pcall((-0.0), setmetatable({}, {__concat = function(a, b) local _ = (math.maxinteger); collectgarbage() end, __pairs = function(a, b) local _ = "1e2"; return #tostring(a) end}))
print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))
v29 = function(...)   setmetatable({}, {__gc = function(o, e)  end})   local v30 = coroutine.create(function(...)     print(pcall(function() local o = setmetatable({}, {__name = 'X', __name = 'X', __lt = function(a, b) local _ = (-1e100); return #tostring(a) end}) return o + table.concat({1, 2, 3}, '', 2, 3), o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))     local v31 = coroutine.create(function(...)       local v32 = load("return ...")       local v33 = coroutine.create(function(...)         print(pcall(function()           local v34 = load("goto l; ::l::")           do local t = {} for i = 1, 100000 do t[i] = {i} end end         error("10") end))         print(pcall(string.rep, 'x', -1))         do local t = {} for i = 1, 100000 do t[i] = {i} end end        end)       print(coroutine.resume(v33, 1, 2))       print(coroutine.resume(v33))       print(coroutine.close(v33))       pcall(function() v32[nil] = (2^53) end)     coroutine.yield((1000)) coroutine.yield("0x1p4") coroutine.yield((1))  end)     print(coroutine.resume(v31, 1, 2))     print(coroutine.resume(v31))     print(coroutine.close(v31))   coroutine.yield((65535)) coroutine.yield("9007199254740993") coroutine.yield("1.5")  end)   print(coroutine.resume(v30, 1, 2))   print(coroutine.resume(v30))   print(coroutine.close(v30))  return ... end
print(pcall(string.find, string.rep('a', 40), string.rep('a*', 10) .. 'b'))
print(xpcall(function() error('x') end, function(m) return debug.traceback(m) end))
pcall(function() v29[(9007199254740993)] = (65535) end)
print(xpcall(function() return 1 end, function(m) return debug.traceback(m) end))
collectgarbage('setstepmul', 1000)
print(pcall(function()
  setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})
error("\u{10FFFF}") end))
print(pcall(function()
  local v35 <close> = setmetatable({}, {__close = function(o, e) error('in __close') end})
  collectgarbage('setpause', 100)
error((math.pi)) end))
local v36 = (function() local t = {} local r = table.remove(t, 1) return r, #t end)()
print(pcall(function() return select('#', (1), pcall(function(...)   setmetatable({}, {__gc = function(o, e) x = (x or 0) + 1 end})   print(pcall(string.find, string.rep('a', 40), string.rep('a*', 20) .. 'b'))  return ... end, {nil, (1e16), x = (0.0)})) end))
local v37 = v36
print(pcall(function()
  collectgarbage('setstepmul', 1000)
error((255)) end))
local v38 = load("return 1")
