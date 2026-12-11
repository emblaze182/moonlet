-- json.decode of a document of 2,000 records, 40 times.
local json = require "json"
local parts = {}
for i = 1, 2000 do
  parts[i] = string.format('{"id":%d,"name":"user-%05d","mail":"user%d@host.test","score":%.2f,'
    .. '"active":%s,"tags":["a","bb","ccc"],"ref":null}', i, i, i, i * 1.25, i % 3 == 0 and "true" or "false")
end
local text = "[" .. table.concat(parts, ",") .. "]"
local n = 0
for _ = 1, 40 do
  local t = json.decode(text)
  n = n + #t + t[#t].id + #t[1].tags
end
print(n, #text)
