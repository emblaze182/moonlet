-- The longest pause of the collector, seen from Lua: keep a large heap
-- alive, call a small function that allocates many times, and time each
-- call. Needs os.clock. Usage: pause.lua [live tables]
local n = tonumber(arg and arg[1]) or 1000000
live = {}
for i = 1, n do live[i] = {i, tostring(i)} end
local function f()
  local t = {}
  for i = 1, 20 do t[i] = {i} end
  return #t
end
local clock = os.clock
for pass = 1, 2 do
  local worst, total = 0, clock()
  for _ = 1, 300000 do
    local s = clock()
    f()
    local e = clock() - s
    if e > worst then worst = e end
  end
  total = clock() - total
  print(string.format("pass %d: slowest call %.2f ms, all calls %.0f ms", pass, worst * 1000, total * 1000))
end
local s = clock()
collectgarbage()
print(string.format("one full collection: %.2f ms", (clock() - s) * 1000))
