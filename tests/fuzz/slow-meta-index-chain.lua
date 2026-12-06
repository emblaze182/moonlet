local t = {} for i = 1, 1999 do t = setmetatable({}, {__index = t}) end
local n = 0 for i = 1, 1e7 do if t.missing == nil then n = n + 1 end end print(n)
