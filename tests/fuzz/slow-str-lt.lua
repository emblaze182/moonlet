local a = string.rep("x", 1e7) local b = string.rep("x", 1e7 - 1) .. "x"
local n = 0 for i = 1, 1e6 do if a < b or a <= b then n = n + 1 end end print(n)
