local f = string.rep("%d", 1e4) local t = {} for i = 1, 1e4 do t[i] = i end
local n = 0 for i = 1, 1e7 do n = n + #string.format(f, table.unpack(t)) end print(n)
