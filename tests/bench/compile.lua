-- Compiling source with load.
local parts = {}
for i = 1, 200 do
  parts[#parts + 1] = ("local function f%d(a, b) if a > b then return a - b else return b * %d end end"):format(i, i)
end
local src = table.concat(parts, "\n")
local n = 0
for i = 1, 30 do
  local f = assert(load(src))
  f()
  n = n + #src
end
print(n)
