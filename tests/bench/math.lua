-- math.floor, sqrt, max and min on mixed numbers.
local n = 0.0
for i = 1, 300000 do
  n = n + math.floor(i / 7) + math.sqrt(i) + math.max(i, 5, 3) + math.min(i % 9, 4)
end
print(string.format("%.3f", n))
