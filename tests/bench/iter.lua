-- Generic for with ipairs, pairs and next.
local t, h = {}, {}
for i = 1, 1000 do t[i] = i h["k" .. i] = i end
local n = 0
for r = 1, 100 do
  for i, v in ipairs(t) do n = n + v end
  for k, v in pairs(h) do n = n + v end
  for k, v in next, t do n = n + v end
end
print(n)
