-- A suspended coroutine with a deep recursion of them is closed.
local C = setmetatable({}, {__close = type})
local function deep(n) local a <close> = C if n > 0 then deep(n - 1) else coroutine.yield() end end
local co = coroutine.create(deep)
coroutine.resume(co, 180000)
coroutine.close(co)
