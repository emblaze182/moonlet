local function fail() error("mine", 0) end
local function handler(e) return "handled " .. e end
print(xpcall(fail, handler))
print(xpcall(coroutine.wrap(fail), handler))
print(xpcall(fail, fail))
local function raise(e) error(e, 0) end
print(xpcall(raise, handler, "not enough memory"))
print(xpcall(raise, handler, "not enough memory!"))
local _, e = pcall(raise, "not enough memory")
print(xpcall(raise, handler, e))
local prefix = "not enough"
print(xpcall(raise, handler, prefix .. " memory"))
print(xpcall(fail, function() raise(e) end))
