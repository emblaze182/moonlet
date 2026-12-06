local a = string.rep(" ", 1e7) .. "1"
local n = 0 for i = 1, 1e6 do n = n + tonumber(a, 10) end print(n)
