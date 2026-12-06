-- A coroutine resumed and yielding, by coroutine.wrap.
local co = coroutine.wrap(function()
  local i = 0
  while true do i = i + 1 coroutine.yield(i) end
end)
local n = 0
for i = 1, 200000 do n = n + co() end
print(n)
