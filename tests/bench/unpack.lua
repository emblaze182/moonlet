-- table.unpack, and select over its results.
local t = {1, 2, 3, 4, 5}
local n = 0
for i = 1, 300000 do
  local a, b, c, d, e = table.unpack(t)
  n = n + a + e + select(2, table.unpack(t))
end
print(n)
