-- Short-lived tables: allocation and collection.
local n = 0
for i = 1, 300000 do
  local p = {x = i, y = i + 1}
  local q = {i, i, i}
  n = n + p.x + q[2]
end
print(n)
