local parts = {}
for i = 1, 200000 do parts[#parts + 1] = "item" .. i end
local s = table.concat(parts, ",")
local n = 0
for i = 1, 100000 do if ("x" .. i) == "x5" then n = n + 1 end end
print(#s, n)
