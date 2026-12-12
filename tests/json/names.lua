-- Names of the modules' functions when the caller gives none, compared
-- with lua-cjson by ./run diff: found among the loaded modules, where
-- `require` put them. A module `new()` makes is not among them.
local json = require "json"
local safe = require "json.safe"
local function msg(f, ...) return select(2, pcall(f, ...)) end
print(msg(json.decode)) print(msg(json.encode)) print(msg(json.decode, "1", 2))
print(msg(json.encode_sort_keys, "x")) print(msg(safe.encode_sort_keys, "x"))
print(msg(json.decode_max_depth, "x")) print(msg(safe.encode_number_precision, 0))
print(msg(json.new().decode)) print(msg(safe.new().encode_sort_keys, "x"))
print(pcall(load("local json = require 'json' return json.decode()", "=c")))
print((select(2, xpcall(json.decode, debug.traceback)):match("\n([^\n]*\n[^\n]*)")))
