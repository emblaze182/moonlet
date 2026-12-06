local function grow(n, ...) if n == 0 then return select("#", ...) end return grow(n - 1, n, ...) end
print(pcall(grow, 200000))
