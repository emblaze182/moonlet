-- A built-in may call another, including itself, through a metamethod.
-- The two engines name their stack limits differently.
local x = setmetatable({}, {__tostring = tostring})
local ok, err = pcall(tostring, x)
print(ok, err:match("stack overflow"))

local t = setmetatable({}, {__tostring = type})
print(string.format("%s %s", t, t))
print(pcall(pcall, error, "broken", 0))
print(coroutine.resume(coroutine.create(pcall), type, 42))
print(xpcall(error, debug.traceback, "broken", 0))

local events = {}
debug.sethook(function(event)
  events[#events + 1] = event
end, "cr")
local a, b, c = pcall(pcall, tostring, t)
debug.sethook()
print(a, b, c, table.concat(events, " "))
