local P = {} P.__index = P
function P.new(x, y) return setmetatable({x = x, y = y}, P) end
function P:add(o) return P.new(self.x + o.x, self.y + o.y) end
local acc = P.new(0, 0)
local one = P.new(1, 2)
for i = 1, 3000000 do acc = acc:add(one) end
print(acc.x, acc.y)
