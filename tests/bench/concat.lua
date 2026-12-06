-- table.concat of a list of strings.
local t = {}
for i = 1, 100 do t[i] = "w" .. i end
local n = 0
for i = 1, 20000 do n = n + #table.concat(t, ",") end
print(n)
