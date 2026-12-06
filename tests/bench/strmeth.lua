-- String methods: sub, find (plain), upper, byte.
local s = string.rep("abcdefghij", 20) .. "needle" .. string.rep("xyz", 10)
local n = 0
for i = 1, 100000 do
  n = n + #s:sub(i % 50 + 1, i % 50 + 10)
  n = n + (s:find("needle", 1, true) or 0)
  n = n + #s:upper() % 7
  n = n + s:byte(i % 100 + 1)
end
print(n)
