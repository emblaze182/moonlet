local t = {}
for i = 1, 2000000 do t[i] = i end
local s = 0
for r = 1, 5 do for i = 1, #t do s = s + t[i] end end
local h = {}
for i = 1, 200000 do h["k" .. i] = i end
local c = 0
for k, v in pairs(h) do c = c + v end
print(s, c)
