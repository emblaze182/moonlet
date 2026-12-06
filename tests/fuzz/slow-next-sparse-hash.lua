local t = {} for i = 1, 1e5 do t["k" .. i] = i end for i = 1, 1e5 - 1 do t["k" .. i] = nil end
local n = 0 for i = 1, 1e7 do n = n + (select(2, next(t)) or 0) end print(n)
