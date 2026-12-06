-- pcall of a function that does not fail.
local function f(x) return x + 1 end
local n = 0
for i = 1, 300000 do
  local ok, v = pcall(f, i)
  n = n + v
end
print(n)
