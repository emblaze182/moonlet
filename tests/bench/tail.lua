-- Tail calls: a loop by tail recursion.
local function loop(n, acc) if n == 0 then return acc end return loop(n - 1, acc + 1) end
local s = 0
for i = 1, 200 do s = s + loop(100000, 0) end
print(s)
