-- string.gsub with a function and with a string replacement.
local s = string.rep("hello world lua moon ", 50)
local n = 0
for i = 1, 1000 do
  local r = s:gsub("%w+", function(w) return w:upper() end)
  n = n + #r
  r = s:gsub("o", "0")
  n = n + #r
end
print(n)
