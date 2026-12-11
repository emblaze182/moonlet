-- json.encode of 2,000 records, 40 times: the records json_decode reads.
-- Their keys come in each engine's own order, so the check is the length.
local json = require "json"
local records = {}
for i = 1, 2000 do
  records[i] = {id = i, name = string.format("user-%05d", i), mail = "user" .. i .. "@host.test",
    score = i * 1.25, active = i % 3 == 0, tags = {"a", "bb", "ccc"}, ref = json.null}
end
local n = 0
for _ = 1, 40 do
  n = n + #json.encode(records)
end
print(n)
