-- math.random with a seed draws what C Lua draws.
print(math.randomseed(42))
local t = {}
for i = 1, 5 do t[#t + 1] = math.random(100) end
for i = 1, 3 do t[#t + 1] = math.random(-10, 10) end
t[#t + 1] = math.random(0)
t[#t + 1] = string.format("%.17g", math.random())
t[#t + 1] = math.random(1, 1000000007)
t[#t + 1] = math.random(math.mininteger, math.maxinteger)
print(table.concat(t, " "))
print(math.randomseed(7, 3))
print(math.random(6), math.random(6), math.random(6), math.random(3, 4))
print(pcall(math.random, 2, 1))
print(pcall(math.random, 1, 2, 3))
-- math.random's ranges and errors, and randomseed's arguments (seeded: the same sequence as C Lua).
math.randomseed(42)
print(math.random(), math.random(10), math.random(-5, 5), math.random(0), math.random(math.mininteger, math.maxinteger))
print(math.random(1, 1), math.random(3, 3), math.random(math.maxinteger - 1, math.maxinteger))
print(pcall(math.random, 2, 1), pcall(math.random, 1.5), pcall(math.random, 1, 2, 3), pcall(math.random, 0, -1))
math.randomseed(7, 13) local a = {} for i = 1, 5 do a[i] = math.random(100) end print(table.concat(a, " "))
print(pcall(math.randomseed, 1.5)) math.randomseed(2.0) print(math.random(1000))
math.randomseed(-1) print(math.random(1000))
print(select("#", math.randomseed(3)), math.randomseed(3))
print(pcall(math.randomseed, "x"), pcall(math.randomseed, 2^63))
math.randomseed(0) local f = math.random() print(f >= 0 and f < 1, math.type(f))
