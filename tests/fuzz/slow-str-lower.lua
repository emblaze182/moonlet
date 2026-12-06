local a = string.rep("x", 1e7)
local n = 0 for i = 1, 1e6 do n = n + a:lower():len() end print(n)
