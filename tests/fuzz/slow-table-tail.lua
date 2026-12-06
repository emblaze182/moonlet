local function grow(n, ...) if n == 0 then return select("#", ...) end local t = {n, ...} return grow(n - 1, table.unpack(t)) end
print(pcall(grow, 200000))
