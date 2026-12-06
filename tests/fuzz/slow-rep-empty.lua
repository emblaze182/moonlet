local n = 0 for i = 1, 1e7 do n = n + #string.rep("", 1e9) + #string.rep("", 1e9, "") end print(n)
