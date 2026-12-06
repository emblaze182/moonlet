-- table.insert and table.remove at the end of a list.
local t, s = {}, 0
for r = 1, 20 do
  for i = 1, 20000 do table.insert(t, i) end
  for i = 1, 20000 do s = s + table.remove(t) end
end
print(s, #t)
