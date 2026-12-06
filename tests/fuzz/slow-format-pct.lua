local f = string.rep("%%", 1e5)
local n = 0 for i = 1, 1e7 do n = n + #string.format(f) end print(n)
