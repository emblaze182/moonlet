-- Calls between Lua functions as the interpreter's fast path makes them.

-- Missing arguments are nil, whatever the caller's registers held, also
-- while the recursion grows the stack on the way down.
local bad = 0
local function f(n, x, y, z)
  if x ~= nil or y ~= nil or z ~= nil then bad = bad + 1 end
  local a, b, c, d, e = n, n * 2, "junk", {}, n + 0.5
  if n == 0 then return 0 end
  return 1 + f(n - 1)
end
print(f(40000), bad)
local function g(n, x)
  if x ~= nil then bad = bad + 1 end
  if n == 0 then return 0 end
  local t = {n, n, n}
  return 1 + g(n - 1)
end
for i = 1, 3 do print(g(20000 * i), bad) end
print(coroutine.wrap(function() return f(30000) end)(), bad)

-- Tail calls: arguments moved down, missing ones nil, results through.
local function a3(x, y, z) return x, y, z end
local function va(...) return a3(...) end
local function one(x) return a3(x) end
local function swap(x, y, z, w) return a3(w, z) end
print(va(1, 2, 3), one(4), swap(5, 6, 7, 8))
local function loop(n, acc) if n == 0 then return acc end return loop(n - 1, acc + 1) end
print(loop(100000, 0))

-- Results: none, one, several, all, adjusted to what the caller wants.
local function r0() end
local function r1() return 1 end
local function r3() return 1, 2, 3 end
print(r0(), r1(), r3())
print((r3()), select("#", r0()), select("#", r3()))
local x, y, z, w = r1()
print(x, y, z, w)
x, y, z, w = r3()
print(x, y, z, w)
print(({r3(), r3()})[4], #{r0(), r3()})

-- Varargs through the dispatch loop: calls of vararg functions with fewer,
-- as many and more arguments than their fixed parameters, `...` taken
-- whole and in part, arguments running to the top (`f(...)`, `f(g())`),
-- tail calls between vararg functions, and counts past one step's worth
-- (16) and past a frame's register window (272).
do
  local function show(...) local t = table.pack(...) for i = 1, t.n do t[i] = tostring(t[i]) end return t.n .. ":" .. table.concat(t, ",") end
  local function v0(...) return show(...) end
  local function v2(a, b, ...) return show(a, b, "|", ...) end
  local function part(...) local x, y, z = ... return show(x, y, z) end
  local function tail0(...) return v0(...) end
  local function tail2(a, ...) return v2(a, ...) end
  local function tailsel(...) return select("#", ...) end
  local function pack(...) local t = {...} return #t, t[1], t[#t] end
  local function keep(a, b, ...) local n = select("#", ...) return function() return a, b, n end end
  local function many(n) local t = {} for i = 1, n do t[i] = i end return table.unpack(t) end
  for _, n in ipairs({ 0, 1, 2, 3, 15, 16, 17, 40, 250, 300 }) do
    local s = show(many(n))
    print(n, v0(many(n)) == s, select("#", part(many(n))), part(many(n)), tail0(many(n)) == s, tailsel(many(n)), pack(many(n)))
    print(n, v2(many(n)):sub(1, 30), tail2(many(n)):sub(1, 30), keep(many(n))())
  end
  print(v0(), v0(nil), v0(nil, nil), v2(), v2(1), v2(1, 2), v2(1, 2, nil), part(), part(1))
  -- A chain of tail calls through vararg functions, deep enough to need
  -- the frames reused.
  local function down(n, ...) if n == 0 then return select("#", ...), ... end return down(n - 1, n, ...) end
  local function down2(n, ...) if n == 0 then return select("#", ...) end return down2(n - 1, ...) end
  print(down(5), down2(100000, 1, 2, 3), select("#", down(200)))
  -- Errors inside, with the arguments moved.
  local function bad(a, ...) local x = ... return a + x end
  print(pcall(bad, 1, 2), pcall(bad, 1), pcall(bad, 1, "x"))
  print(pcall(function(...) return bad(...) end, 1, {}))
  -- Upvalues of moved parameters, and a recursion of vararg calls.
  local function counter(start, ...) local n = start + select("#", ...) return function() n = n + 1 return n end end
  local c = counter(10, 1, 2, 3) print(c(), c())
  local function sum(...) local n = select("#", ...) if n == 0 then return 0 end local a = ... return a + sum(select(2, ...)) end
  print(sum(many(100)), pcall(sum, many(300)))
end
-- Library functions called from the dispatch loop: errors name them by
-- the call (directly, through a local, as a for iterator), any number of
-- results, finalizers they start, Lua they call back.
do
  local sub, rep, nx = string.sub, string.rep, next
  print(pcall(function() return string.sub() end))
  print(pcall(function() return sub() end))
  print(pcall(function() return rep("x", {}) end))
  print(pcall(function() for k in next, 1 do end end))
  print(pcall(function() for k in nx, 1 do end end))
  print(pcall(function() for i, v in ipairs() do end end))
  print(select("#", table.unpack({1, 2, 3}, 1, 3)), select(2, table.unpack({1, 2, 3})))
  local a, b, c, d = string.byte("abc", 1, -1)
  print(a, b, c, d)
  local function many(...) return select("#", ...) end
  print(many(string.byte(rep("z", 50), 1, -1)))
  for i, x, y, z in ipairs({{}, {}}) do print(i, type(x), y, z) end
  local log = {}
  for k, v in next, {10, 20, 30} do log[#log + 1] = k .. "=" .. v end
  print(table.concat(log, " "))
  -- A finalizer a collection in a library call starts runs at once.
  local order = {}
  for i = 1, 3 do
    setmetatable({}, {__gc = function() order[#order + 1] = "gc" .. i end})
    collectgarbage()
    order[#order + 1] = "after" .. i
  end
  print(table.concat(order, " "))
  -- Lua called back by a library function called from the loop.
  print(string.gsub("abc", "%w", function(ch) return ch:upper() .. "," end))
  print(pcall(pcall, error, "e"))
  local sorted = {3, 1, 2} table.sort(sorted, function(x, y) return x > y end)
  print(table.concat(sorted, ","))
  -- A library function as a for iterator that calls Lua.
  local function wrapnext(t, k) return next(t, k) end
  local n = 0
  for k, v in pcall, wrapnext do n = n + 1 if n > 2 then break end end
  print(n)
end
