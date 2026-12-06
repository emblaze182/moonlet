-- Numbers made strings: tostring and concatenation.
local n = 0
for i = 1, 200000 do
  local s = tostring(i) .. ":" .. i * 0.5
  n = n + #s + #(i .. "")
end
print(n)
