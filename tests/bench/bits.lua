-- Integer division and the bitwise operators.
local n = 0
for i = 1, 1000000 do n = n + (i // 3) + (i & 255) + (i << 2 >> 3) ~ i end
print(n)
