local function nest(n) if n == 0 then error("x") end return pcall(nest, n - 1) end
local r = table.pack(nest(150000))
print(r.n)
