-- The table library, compared with C Lua by ./run diff.
local function show(...) local t = table.pack(...) for i = 1, t.n do t[i] = tostring(t[i]) end print(table.concat(t, " | ")) end
local t = {5, 3, 8, 1, 9, 2}
table.sort(t) show(table.concat(t, ","))
table.sort(t, function(a, b) return a > b end) show(table.concat(t, ","))
local s = {"pear", "apple", "fig"} table.sort(s) show(table.concat(s, ","))
local m = {3, 1.5, 2, -1, 0.5} table.sort(m) show(table.concat(m, ","))
local r = {} table.insert(r, "a") table.insert(r, 1, "b") table.insert(r, 3, "c") show(table.concat(r, ","))
show(table.remove(r), table.remove(r, 1), table.concat(r, ","))
show(table.unpack({1, 2, 3})) show(table.unpack({1, 2, 3}, 2)) show(table.unpack({1, 2, 3}, 2, 5))
show(table.move({1, 2, 3}, 1, 3, 2)[3], table.concat(table.move({1, 2, 3}, 1, 3, 3, {}), ",", 3, 5))
local p = table.pack(1, nil, 3) show(p.n, p[1], p[2], p[3])
-- Through metamethods.
local log = {}
local proxy = setmetatable({}, {
  __index = function(_, k) return rawget(log, k) end,
  __newindex = function(_, k, v) rawset(log, k, v) end,
  __len = function() return #log end,
})
table.insert(proxy, "x") table.insert(proxy, "y") table.insert(proxy, 1, "w")
show(#proxy, table.concat(proxy, "-"), table.unpack(proxy))
show(table.remove(proxy, 1), table.concat(log, "-"))
local objs = {} for i = 1, 20 do objs[i] = {k = (i * 7) % 11} end
table.sort(objs, function(a, b) return a.k < b.k end)
local ks = {} for i = 1, 20 do ks[i] = objs[i].k end show(table.concat(ks, ","))
show(pcall(table.sort, {3, 1, 2}, function() return true end))
show(pcall(table.insert, nil, 1))
show(pcall(table.insert, {}, 5, 1))
show(pcall(table.concat, {1, {}, 3}))
show(pcall(table.sort, {1, "x", 2}))
show(select("#", table.unpack({}, 1, 0)))
-- Constructors with nils: the array part is sized as C Lua sizes it, so
-- '#' and table.unpack see the same border.
local function pass(...) return ... end
print(#{nil, nil, 3}, #{1, nil, 3}, #{nil}, #{1, 2, nil}, #{1, nil}, #{nil, 2})
print(#{pass(nil, nil, 3)}, #{pass(1, nil, 3)}, #{pass(nil)}, #{pass(1, 2, nil)}, #{pass(nil, 2)})
print(#{1, 2, 3, nil, 5, nil, nil, 8}, #{nil, nil, nil, nil, 5}, #{n = 1, nil, 2})
print(select("#", table.unpack({pass(nil, nil, 3)})), #table.pack(nil, nil, 3))
local mixed = {[2] = "x", nil, nil, [5] = "y"} print(mixed[2], #mixed)
local args = (function(...) return {...} end)(1, nil, nil, 4) print(#args, args[4])
local big = {} for i = 1, 120 do big[i] = i end
local copy = {table.unpack(big)} copy[60] = nil print(#copy)
print(#{pass(nil, 1e15, nil)}, #{nil, 2, nil}, #{1, nil, 3, nil}, #{nil, nil, 3, nil, nil})
-- The table functions' errors, as C Lua words and places them: called
-- directly (the caller's name and line) and through pcall (none).
print(pcall(table.unpack, "a.b", math.mininteger))
print(pcall(table.move, 1)) print(pcall(table.move, {}, 1, 2))
print(pcall(table.remove, "abc")) print(pcall(table.insert, "abc", 1)) print(pcall(table.sort, "abc"))
print(pcall(table.sort, {}, 1)) print(pcall(table.sort, {3, 1}, 1)) print(pcall(table.concat, {}, {}))
print(pcall(table.insert, {}, 1, 2, 3)) print(pcall(table.insert, setmetatable({}, {__len = function() return 0 end}), 5, 1))
print(pcall(function() table.insert({}, 1, 2, 3) end))
print(pcall(function() local tinsert = table.insert tinsert(setmetatable({}, {__len = function() return 0 end}), 5, 1) end))
print(pcall(function() return table.unpack(setmetatable({}, {__index = function() return 1 end}), 1, "x") end))
print(pcall(string.pack)) print(pcall(string.pack, "i4")) print(pcall(string.pack, "i4i4", 1))
print(string.packsize("i4\0i8"), pcall(string.pack, "\255"))
print(load("\0x"), load("x", "a\0b"), load("x", "n", "t\0b"))
-- The table functions on proxies: the metamethods they call, in C Lua's order.
local function proxy(n)
  local store, log = {}, {}
  for i = 1, n do store[i] = i * 10 end
  local p = setmetatable({}, {
    __index = function(_, k) log[#log + 1] = "get" .. tostring(k) return store[k] end,
    __newindex = function(_, k, v) log[#log + 1] = "set" .. tostring(k) store[k] = v end,
    __len = function() log[#log + 1] = "len" return n end,
  })
  return p, store, log
end
local p, s, log = proxy(3) table.insert(p, 99) print(table.concat(log, ","), s[4])
p, s, log = proxy(3) table.insert(p, 1, 5) print(table.concat(log, ","), s[1], s[4])
p, s, log = proxy(3) print(table.remove(p), table.concat(log, ","))
p, s, log = proxy(3) print(table.remove(p, 1), table.concat(log, ","), s[1], s[3])
p, s, log = proxy(3) print(table.concat(p, "-"), table.concat(log, ","))
p, s, log = proxy(3) print(table.unpack(p)) print(table.concat(log, ","))
p, s, log = proxy(4) table.move(p, 1, 3, 2) print(table.concat(log, ","), s[1], s[2], s[3], s[4])
p, s, log = proxy(4) table.sort(p, function(a, b) return a > b end) print(s[1], s[2], s[3], s[4], #log > 0)
local t = {1, 2, 3, 4, 5} table.move(t, 2, 5, 1) print(table.concat(t, ","))
t = {1, 2, 3, 4, 5} table.move(t, 1, 4, 2) print(table.concat(t, ","))
print(table.concat({1, 2.5, "x"}, ", ", 2), table.concat({}, "x"), table.concat({1, 2}, nil), pcall(table.concat, {1, {}, 3}))
print(table.remove({}), table.remove({}, 0), pcall(table.remove, {1}, 3), table.remove({1, 2}, 3), #table.pack(table.unpack({1, 2, 3}, -1, 1)))

-- Inheritance: chains of `__index` tables of each length up to past the
-- hot loop's limit (8), a key found at each level or none, integer keys,
-- a function or a string as `__index` on the way, a field and a method
-- call, and a cycle.
do
  local function chain(n, at)
    local top = { [1] = "one", name = "top" .. n }
    local t = top
    for i = 1, n do
      local up = t
      t = setmetatable({}, { __index = up })
      if i == n - at then t.near = "near" .. i end
    end
    return t
  end
  for n = 0, 12 do
    local o = chain(n, 2)
    print(n, o.name, o[1], o.near, o.missing, o[2], rawget(o, "name"))
  end
  local called = 0
  local mid = setmetatable({}, { __index = function(_, k) called = called + 1 return k .. "!" end })
  local o = setmetatable({}, { __index = setmetatable({}, { __index = mid }) })
  print(o.x, o.y, called)
  local s = setmetatable({}, { __index = setmetatable({}, { __index = "abc" }) })
  print(type(s.len), s.upper and s.upper("x"), s.len("four"))
  local Base = {} Base.__index = Base
  function Base:who() return "base " .. self.n end
  local Mid = setmetatable({}, Base) Mid.__index = Mid
  local Leaf = setmetatable({}, Mid) Leaf.__index = Leaf
  function Mid:what() return "mid" end
  local x = setmetatable({ n = 7 }, Leaf)
  for _ = 1, 3 do print(x:who(), x:what(), x.n, x.none) end
  local a = {}
  setmetatable(a, { __index = a })
  print(pcall(function() return a.k end))
  local p, q = {}, {}
  setmetatable(p, { __index = q }) setmetatable(q, { __index = p })
  print(pcall(function() return p.k end))
end

-- `#` in each case the hot loop takes or leaves: strings, arrays with
-- trailing nils and holes, a hash part past the array, `__len` and a
-- metatable without it, other values (errors); and runs of nils past the
-- four the hot loop writes.
do
  local function len(x) local ok, n = pcall(function() return #x end) return ok and n or n:gsub("^.-:%d+: ", "") end
  local t = {} for i = 1, 10 do t[i] = i end
  local u = {1, 2, 3, nil, 5, nil, nil, nil}
  local h = {} h[1] = 1 h[2] = 2 h.x = 1 h[3] = 3
  local g = {n = 1}
  local m = setmetatable({1, 2}, { __len = function() return 42 end })
  local w = setmetatable({1, 2, 3}, {})
  print(len(""), len("abc"), len(t), len(u), len(h), len(g), len(m), len(w), len({}), len({nil, nil, 3}))
  t[10] = nil t[9] = nil print(len(t)) t[11] = 11 print(len(t) == 8 or len(t) == 11)
  print(len(nil), len(1), len(true), len(print))
  local a, b, c, d, e, f, g2 = 1, 2
  print(a, b, c, d, e, f, g2)
  local p, q, r, s, v
  print(p, q, r, s, v)
  for i = 1, 3 do local x, y, z, k, l, n2 print(i, x, y, z, k, l, n2) x, y, l = i, i, i end
end
