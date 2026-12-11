-- Live memory per kind of object, in KB, after two full collections: the
-- holding list included. Each line is "case<TAB>KB", for scripts/mem.sh.
local function kb() collectgarbage() collectgarbage() return collectgarbage("count") end
print(("%s\t%.1f"):format("fresh state, all libraries", kb()))
local function measure(name, make)
  local a = kb() local keep = make() local b = kb()
  print(("%s\t%.1f"):format(name, b - a)) keep = nil
end
measure("100,000 tables {i}", function() local t = {} for i = 1, 1e5 do t[i] = {i} end return t end)
measure("100,000 empty tables", function() local t = {} for i = 1, 1e5 do t[i] = {} end return t end)
measure("100,000 strings \"s\"..i", function() local t = {} for i = 1, 1e5 do t[i] = "s" .. i end return t end)
measure("100,000 closures", function() local t = {} for i = 1, 1e5 do t[i] = function() return i end end return t end)
measure("1,000,000 integers in a list", function() local t = {} for i = 1, 1e6 do t[i] = i end return t end)
measure("100,000 string keys -> numbers", function() local t = {} for i = 1, 1e5 do t["k" .. i] = i end return t end)
measure("100,000 records {x=,y=,name=}", function() local t = {} for i = 1, 1e5 do t[i] = {x = i, y = i, name = "n"} end return t end)
measure("1,000 coroutines", function() local t = {} for i = 1, 1e3 do t[i] = coroutine.create(function() coroutine.yield() end) coroutine.resume(t[i]) end return t end)
