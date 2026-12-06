local n = 0 for i = 1, 1e7 do n = n + #string.pack("i16", 1) + #string.pack(string.rep(" ", 1e5) .. "b", 1) end print(n)
