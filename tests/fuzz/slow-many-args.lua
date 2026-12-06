local t = {} for i = 1, 60000 do t[i] = i end
local f = function(...) return select("#", ...) end
local n = 0 for i = 1, 3000 do n = n + f(table.unpack(t)) end print(n)
