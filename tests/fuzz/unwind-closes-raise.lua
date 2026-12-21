-- An error through a deep recursion, each frame with variables whose __close raises.
local C = setmetatable({}, {__close = function() error("c", 0) end})
local function deep(n)
  local a <close> = C
  local b <close> = C
  if n > 0 then deep(n - 1) end
  error("e", 0)
end
pcall(deep, 60000)
