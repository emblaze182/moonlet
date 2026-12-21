-- Errors caught by an xpcall on top of a deep stack.
local handler, fail = function(e) return e end, function() error("x", 0) end
local function deep(n) if n > 0 then deep(n - 1) end while true do xpcall(fail, handler) end end
deep(150000)
