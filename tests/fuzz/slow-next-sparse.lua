local t = {table.unpack({}, 1, 5e5)} t[5e5] = 1
local n = 0 for i = 1, 1e7 do n = n + (next(t) or 0) end print(n)
