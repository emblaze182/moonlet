-- Calls that fail at the frame limit, above many library calls.
local function f() pcall(f) while true do pcall(f) end end
f()
