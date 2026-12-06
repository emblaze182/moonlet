-- Library functions called from Lua: math.abs, string.byte, select.
local abs, byte, select = math.abs, string.byte, select
local s = 0
for i = 1, 10000000 do s = s + abs(-i) + byte("a") + select("#", i, i) end
print(s)
