local function f(...) return ... end
local t = {} for i = 1, 200 do t[i] = i end
local function grow(n, ...) if n == 0 then return select("#", ...) end return grow(n - 1, f(n, ...)) end
print(pcall(grow, 200000))
