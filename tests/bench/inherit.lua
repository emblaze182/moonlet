-- Method calls through a chain of __index tables (inheritance).
local Base = {} Base.__index = Base
function Base.new(x) return setmetatable({x = x}, Base) end
function Base:get() return self.x end
local Mid = setmetatable({}, {__index = Base}) Mid.__index = Mid
local Leaf = setmetatable({}, {__index = Mid}) Leaf.__index = Leaf
function Leaf.new(x) return setmetatable({x = x}, Leaf) end
local o = Leaf.new(3)
local n = 0
for i = 1, 300000 do n = n + o:get() + #tostring(nil) end
print(n)
