-- string.format with integers, strings, floats and hex.
local n = 0
for i = 1, 200000 do n = n + #string.format("%d %s %5.2f %x", i, "item", i / 3, i) end
print(n)
