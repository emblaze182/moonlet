local a = string.rep("x", 1e7) local b = string.rep("x", 1e7 - 1) .. "x"
local n = 0 for i = 1, 1e6 do n = n + select("#", string.byte(a, 1, 1e5)) end print(n)
