-- The generic for: its iterator and control variables named as C Lua names them; its closing value.
print(pcall(function() for k in 5 do end end))
print(pcall(function() for k in nil do end end))
print(pcall(function() local t = {} for k in t.iter do end end))
print(pcall(function() for k, v in {} do end end))
print(pcall(function() for k, v in setmetatable({}, {__call = function(s, st, c) if not c then return 1, 'a' end end}) do print(k, v) end end))
local log = {}
local function closer(name) return setmetatable({}, {__close = function(_, e) log[#log + 1] = name .. ":" .. tostring(e) end}) end
for i in function(_, c) c = (c or 0) + 1 if c <= 2 then return c end end, nil, nil, closer("a") do log[#log + 1] = i end
print(pcall(function() for i in function(_, c) c = (c or 0) + 1 if c <= 2 then return c end end, nil, nil, closer("b") do error("stop") end end))
for i in function(_, c) return nil end, nil, nil, closer("c") do end
for i in function(_, c) c = (c or 0) + 1 return c end, nil, nil, closer("d") do if i == 3 then break end end
print(table.concat(log, " "))
print(pcall(function() for i in next, {}, nil, 42 do end end))
print(pcall(function() for k in pairs(nil) do end end))
print(pcall(function() for k in ipairs() do end end))
local t = setmetatable({}, {__pairs = function(t) return function(_, k) if not k then return 1, "x" end end, t, nil end})
for k, v in pairs(t) do print("pairs", k, v) end
print(pcall(function() local x <close> = 42 end))
print(pcall(function() local a, b <close> = 1, {} end))
