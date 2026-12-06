local co = coroutine.wrap(function(...) local n = select("#", ...) while true do n = select("#", coroutine.yield(n, ...)) end end)
local t = {} for i = 1, 100000 do t[i] = i end
local s = 0 for i = 1, 2000 do s = s + co(table.unpack(t)) end print(s)
