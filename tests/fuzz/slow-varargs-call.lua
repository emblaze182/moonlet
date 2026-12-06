local function grow(n, ...) if n == 0 then return select("#", ...) end local r = grow(n - 1, n, ...) return r end
print(pcall(grow, 200000))
