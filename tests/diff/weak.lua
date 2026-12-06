-- Weak values: objects go, strings and numbers stay.
local t = setmetatable({}, {__mode = "v"})
t[1] = {}; t[2] = "str"; t[3] = 42; t.x = function() end
local keep = {}; t[4] = keep
collectgarbage()
print(t[1], t[2], t[3], t.x, t[4] == keep)

-- Weak keys.
local k = setmetatable({}, {__mode = "k"})
local alive = {}
k[alive] = 1; k[{}] = 2; k["s"] = 3
collectgarbage()
local n = 0
for key, v in pairs(k) do n = n + 1 end
print(n, k[alive], k.s)

-- Ephemerons: a value that refers to its own key does not keep it.
local e = setmetatable({}, {__mode = "k"})
do
  local key = {}
  e[key] = {ref = key}
end
local held = {}
e[held] = {ref = held}
collectgarbage()
n = 0
for _ in pairs(e) do n = n + 1 end
print(n, e[held].ref == held)

-- Chains of ephemerons.
local c = setmetatable({}, {__mode = "k"})
local a = {}
local b, d = {}, {}
c[a] = b; c[b] = d; c[d] = "end"
collectgarbage()
print(c[a] == b, c[b] == d, c[d])
a = nil
collectgarbage()
n = 0
for _ in pairs(c) do n = n + 1 end
print(n)

-- Both weak.
local kv = setmetatable({}, {__mode = "kv"})
kv[{}] = 1; kv[1] = {}; kv[keep] = keep
collectgarbage()
n = 0
for _ in pairs(kv) do n = n + 1 end
print(n, kv[keep] == keep)

-- A weak table as a cache, with next during the traversal.
local cache = setmetatable({}, {__mode = "v"})
for i = 1, 100 do cache[i] = {i} end
collectgarbage()
print(next(cache))

-- Closures and coroutines as weak values.
local w = setmetatable({}, {__mode = "v"})
w.f = function() return 1 end
w.co = coroutine.create(function() end)
local f2 = function() return 2 end
w.g = f2
collectgarbage()
print(w.f, w.co, w.g == f2)
