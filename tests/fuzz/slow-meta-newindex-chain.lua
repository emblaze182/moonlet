local t = {} for i = 1, 1999 do t = setmetatable({}, {__newindex = t}) end
for i = 1, 1e7 do t.x = nil end print(1)
