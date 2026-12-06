local s, t = 0, 0
for i = 1, 100000000 do s = s + i t = t + s end
print(s, t)
