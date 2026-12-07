-- Every walk of a deep stack: a traceback, error with a level, and the
-- debug functions with a level, in a loop 150,000 frames down.
local function deep(d)
  if d == 0 then
    while true do
      debug.traceback("x")
      pcall(error, "x", 1000000)
      debug.getinfo(100000, "l")
      debug.getlocal(100000, 1)
    end
  end
  return deep(d - 1) + 1
end
deep(150000)
