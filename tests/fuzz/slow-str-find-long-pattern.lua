local a = string.rep("a", 1e7) local p = string.rep("a", 1e4) .. "b"
local n = 0 for i = 1, 1e6 do n = n + (a:find(p, 1, true) or 0) end print(n)
