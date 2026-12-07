-- json.safe, compared with lua-cjson's cjson.safe: errors come back as
-- nil and a message.
local json = require "json"
local safe = require "json.safe"

local function try(label, f)
  local r = table.pack(pcall(f))
  local out = {}
  for i = 2, r.n do out[#out + 1] = tostring(r[i] == json.null and "<null>" or r[i]) end
  print(label, r[1] and "ok" or "error", r.n - 1, table.concat(out, " | "))
end
try("encode", function () return safe.encode({1, 2}) end)
try("decode", function () return safe.decode("[1,2]")[2] end)
try("bad json", function () return safe.decode("[1,") end)
try("bad value", function () return safe.encode(print) end)
try("nan", function () return safe.encode(0/0) end)
try("sparse", function () return safe.encode({[1000] = 1}) end)
try("cycle", function () local t = {} t[1] = t return safe.encode(t) end)
try("deep", function () return safe.decode(string.rep("[", 1001)) end)
try("no argument", function () return safe.encode() end)
try("decode no argument", function () return safe.decode() end)
try("decode table", function () return safe.decode({}) end)
try("bad setting", function () return safe.encode_number_precision(0) end)
try("bad setting 2", function () return safe.encode_max_depth("x") end)
try("same null", function () return safe.null == json.null, safe.array_mt == json.array_mt end)
try("new is safe", function () return safe.new().decode("x") end)
try("new from json raises", function () return json.new().decode("x") end)
try("names", function () return json._NAME, safe._NAME, type(json._VERSION) end)
try("own settings", function () safe.encode_sort_keys(true) return json.encode_sort_keys(), safe.encode_sort_keys() end)
