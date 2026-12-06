local f = string.rep("b", 1e5) local s = string.rep("\0", 1e5)
local n = 0 for i = 1, 1e7 do n = n + select("#", string.unpack(f, s)) end print(n)
