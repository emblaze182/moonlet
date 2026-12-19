local o = setmetatable({}, {__call = function(self, n)
  if n == 0 then return "end", self end
  return self(n - 1)
end})
local ok, result, self = pcall(o, 400000)
print(ok, result, self == o)

local function invoke(f, ...) return f(...) end
local proxy
proxy = setmetatable({}, {__call = setmetatable({}, {
  __call = function(_, obj, ...) return obj == proxy, ... end
})})
print(invoke(proxy, 3, nil, 5))
