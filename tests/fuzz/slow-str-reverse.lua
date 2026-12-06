local a = string.rep("x", 1e6)
local n = 0 for i = 1, 1e6 do n = n + #tostring(a) + #a:reverse() end print(n)
