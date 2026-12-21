-- The steps run out in a deep recursion with such variables: nothing is closed.
local C = setmetatable({}, {__close = type})
local function deep(n) local a <close> = C if n > 0 then deep(n - 1) end while true do end end
deep(170000)
