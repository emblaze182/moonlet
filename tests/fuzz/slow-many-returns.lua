local t = {} for i = 1, 60000 do t[i] = i end
local function many() return table.unpack(t) end
local n = 0 for i = 1, 3000 do n = n + select("#", many()) end print(n)
