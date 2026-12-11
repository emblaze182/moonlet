-- json.encode of a small document, 100,000 times: the cost of a call.
local json = require "json"
local doc = {op = "set", key = "k1", value = {1, 2, 3}, ok = true}
local n = 0
for _ = 1, 100000 do
  n = n + #json.encode(doc)
end
print(n)
