-- Scopes: repeat-until, goto continue and backwards, closures per iteration, shadowing, <const>.
local fs = {}
local i = 0
repeat local j = i * 10 fs[#fs + 1] = function() return j end i = i + 1 until j >= 20
print(#fs, fs[1](), fs[2](), fs[3]())
local out = {}
for a = 1, 3 do
  for b = 1, 3 do
    if b == 2 then goto continue end
    out[#out + 1] = a .. b
    ::continue::
  end
end
print(table.concat(out, " "))
local gs = {}
do
  local k = 1
  ::top::
  local v = k * 100
  gs[#gs + 1] = function() return v end
  k = k + 1
  if k <= 3 then goto top end
end
print(gs[1](), gs[2](), gs[3]())
local ws = {}
local w = 0
while w < 3 do w = w + 1 local c = w ws[w] = function() c = c + 1 return c end end
print(ws[1](), ws[1](), ws[2](), ws[3]())
local x = 1
do local x = x + 1 print(x) do local x = x * 10 print(x) end print(x) end
print(x)
local function shadow(x, x2) local x = x2 return x end
print(shadow(1, 2))
local K <const> = 5
local function useK() return K * 2 end
print(useK(), K)
local t = {}
for n = 1, 3 do t[n] = function() n = n + 10 return n end end
print(t[1](), t[1](), t[2]())
local sum = 0
for _, v in ipairs({1, 2, 3}) do local v2 = v sum = sum + (function() return v2 end)() end
print(sum)
do
  local r = 0
  goto skip
  r = 1
  ::skip::
  print(r)
end
local function early(n) for q = 1, 10 do if q == n then return q end end return -1 end
print(early(4), early(20))
local brk = {}
for p = 1, 5 do if p > 3 then break end local cp = p brk[p] = function() return cp end end
print(#brk, brk[3]())
-- Compile-time constants (<const> with a constant value, C Lua's RDKCTC): no register, no upvalue, named as C Lua names constants.
do
local function nups(f) local n = 0 while debug.getupvalue(f, n + 1) do n = n + 1 end return n end
local function ups(f) local t = {} for i = 1, 10 do local name = debug.getupvalue(f, i) if not name then break end t[#t + 1] = name end return table.concat(t, ",") end
do local x <const> = 10 local function f() return x end print(nups(f), ups(f), f()) end
do local x <const> = "str" local function f() return x .. "!" end print(nups(f), f()) end
do local x <const> = 1 + 2 * 3 local function f() return x end print(nups(f), f()) end
do local x <const> = nil local y <const> = true local function f() return x, y end print(nups(f), f()) end
do local x <const> = {} local function f() return x end print(nups(f), ups(f)) end
do local a <const>, b <const> = 1, 2 local function f() return a + b end print(nups(f), ups(f), f()) end
do local a <const>, b <const> = 1 local function f() return a, b end print(nups(f), ups(f), f()) end
do local x <const> = 5 local y = 6 local function f() return y end print(nups(f), ups(f), f()) end
do local x <const> = 5 local y = x + 1 local z <const> = y local function f() return x, y, z end print(nups(f), ups(f), f()) end
do local x <const> = 2^53 local function f() return x end print(nups(f), math.type(f())) end
do local x <const> = 10 // 0.0 local function f() return x end print(nups(f), f()) end
do local x <const> = "a" .. "b" local function f() return x end print(nups(f), ups(f), f()) end
do local x <const> = -5 local function f() return x end print(nups(f), f()) end
do local x <const> = 7 local function g() local function h() return x end return h end print(nups(g), nups(g()), g()()) end
for _, src in ipairs{"local x <const> = 1 x = 2", "local x <const> = 1 function f() x = 2 end", "local x <const> = 1 local function f() x = 2 end",
  "local x <const> = 1 function x() end", "local x <const> = 1 local y = 2 x, y = 3, 4", "local x <const> = 'k' return x()", "local x <const> = 5 return x.y",
  "local x <const> = 5 return #x", "local x <const> = nil return x + 1", "local x <const> = 1 do local x = 2 x = 3 return x end"} do
  print(select(2, pcall(load(src, "=s"))) or select(2, load(src, "=s")))
end
do local k <const> = 3 local t = {} for i = 1, k do t[i] = i * k end print(#t, t[3]) end
do local k <const> = 2 while true do local j <const> = k * 2 if j > 0 then break end end print("ok") goto skip local z = 1 ::skip:: end
end
