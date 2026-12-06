local function rec(n) return 1 + rec(n + 1) end
local ok, e = pcall(rec, 1) print(ok, (tostring(e):gsub("^.-:%d+: ", "")))
local function prec(n) return pcall(prec, n + 1) end
print(select("#", prec(1)) > 0)
local ok2, e2 = pcall(function() local t = {} for i = 1, 300 do t = setmetatable({}, {__index = t}) end return t.x end) print(ok2, e2)
print(pcall(table.unpack, {}, 1, 1e7))
print(pcall(string.rep, "x", 1e10))
local ok3, e3 = pcall(function() local s = "return " .. string.rep("(", 300) .. "1" .. string.rep(")", 300) return load(s) end) print(ok3, e3)
print(load(string.rep("a = ", 1) .. string.rep("{", 300) .. string.rep("}", 300)))
local co = coroutine.wrap(function() local function r() return r() + 1 end return r() end)
local ok4, e4 = pcall(co) print(ok4, (tostring(e4):gsub("^.-:%d+: ", "")))
