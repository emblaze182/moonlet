-- Vararg functions: passing ..., packing it, select("#").
local function three(...) local a, b, c = ... return a + b + c end
local function pass(...) return three(...) end
local function pack(...) local t = {...} return #t end
local function count(...) return select("#", ...) end
local n = 0
for i = 1, 200000 do n = n + pass(i, 1, 2) + pack(i, i, i) + count(i, i) end
print(n)
