-- table.sort, with and without a comparison function.
local x, s = 12345, 0
local function rnd() x = (x * 1103515245 + 12345) % 2147483648 return x end
for r = 1, 4 do
  local t = {}
  for i = 1, 20000 do t[i] = rnd() end
  table.sort(t)
  local u = {}
  for i = 1, 20000 do u[i] = rnd() end
  table.sort(u, function(a, b) return a > b end)
  s = s + t[1] % 1000 + u[1] % 1000
end
print(s)
