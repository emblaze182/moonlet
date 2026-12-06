-- Closures made in a loop, and called.
local n = 0
for i = 1, 300000 do
  local f = function() return i end
  local g = function(x) return x + i end
  n = n + f() + g(1)
end
print(n)
