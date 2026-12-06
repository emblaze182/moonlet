local f = function() return 1 end for i = 1, 1999 do f = setmetatable({}, {__call = f}) end
local n = 0 for i = 1, 1e7 do n = n + f() end print(n)
