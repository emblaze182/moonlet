-- The same to an xpcall: its handler runs for each error.
local C = setmetatable({}, {__close = function() error("c", 0) end})
local function deep(n) local a <close> = C if n > 0 then deep(n - 1) end error("e", 0) end
xpcall(deep, function(e) return e end, 60000)
