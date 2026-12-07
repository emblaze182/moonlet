-- Order of evaluation and of assignment, as C Lua has them.
local log = {}
local function L(x) log[#log + 1] = tostring(x) return x end
local t = {}
local i = 1
i, t[i] = i + 1, 20 print(i, t[1], t[2])
local a, b, c = 1, 2, 3
a, b, c = c, a, b print(a, b, c)
t = setmetatable({}, {__newindex = function(_, k, v) L("set" .. k .. "=" .. tostring(v)) end})
t[L(1)], t[L(2)] = L("x"), L("y") print(table.concat(log, " ")) log = {}
local function f() L("f") return 1 end
local function g() L("g") return 2 end
local r = {f(), g(), [L(3)] = L("v3"), L("tail")} print(table.concat(log, " ")) log = {}
local x = L(1) + L(2) * L(3) print(table.concat(log, " ")) log = {}
local y = L("a") .. L("b") .. L("c") print(table.concat(log, " ")) log = {}
local z = L(1) < L(2) and L(3) or L(4) print(table.concat(log, " ")) log = {}
local obj = {m = function(self, p) L("m:" .. tostring(p)) end}
(L("obj") and obj):m(L("arg")) print(table.concat(log, " ")) log = {}
local u = setmetatable({}, {__index = function(_, k) L("get" .. k) return k end})
local w = u[L("k1")] .. u[L("k2")] print(table.concat(log, " ")) log = {}
do local p, q = L(1), L(2), L(3) end print(table.concat(log, " ")) log = {}
local function multi() return L("m1"), L("m2") end
local m1, m2, m3 = multi(), L("after") print(m1, m2, m3, table.concat(log, " ")) log = {}
local arr = {} local k = 1
arr[k], k = 10, 2 print(arr[1], arr[2], k)
k = 1 k, arr[k] = 3, 30 print(arr[1], arr[3], k)
local s = setmetatable({}, {__newindex = function(_, k2, v) L(k2 .. "<-" .. v) end})
s.a, s.b, s.c = 1, 2, 3 print(table.concat(log, " ")) log = {}
-- An upvalue assigned in the same statement as a field of it named by a
-- constant: the field is set in the table the upvalue held before.
do
  local a, b = {}, nil
  local function f() b, a.x, a = a, 10, 20 end
  f() print(a, b.x)
  a = {}
  local function g() a, b, a.y = 5, a, 7 end
  g() print(a, b.y)
  local c = {} local old = c
  local function h() c.p, c.q, c = 1, 2, 3 end
  h() print(c, old.p, old.q)
  local d = {} old = d
  local function k() d, d.w = 4, 5 end
  k() print(d, old.w)
end
do -- a global and _ENV, through an upvalue
  local p, G, t = print, {}, {}
  local _ENV = G
  local function f() gz, _ENV = 3, t end
  f() p(G.gz, t.gz, _ENV == t)
end
local G, env = _G, {}
gx, _ENV = 1, env
G.print(G.gx, env.gx)
_ENV = G
gx = nil
