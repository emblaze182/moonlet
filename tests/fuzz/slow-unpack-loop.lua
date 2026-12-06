local s = {} for i = 1, 200000 do s[i] = i end
local n = 0
for i = 1, 1000 do n = n + select("#", table.unpack(s, 1, 50000)) end print(n)
