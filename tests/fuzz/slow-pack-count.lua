local n = 0 for i = 1, 1e7 do n = n + #string.pack("c1000000", "") end print(n)
