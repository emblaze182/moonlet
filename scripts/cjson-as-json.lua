-- lua-cjson under the names moonlet-json has, `json` and `json.safe`, for
-- lua5.4 in the comparisons and benchmarks: `lua5.4 -e "dofile'scripts/cjson-as-json.lua'"`.
-- Loaded through loadlib, so the name cjson never enters package.loaded and
-- C Lua knows the functions only as `json.*`. `_NAME` is set to "json",
-- the one difference by name alone.
local p = package.searchpath("cjson", package.cpath)
for name, open in pairs{json = "luaopen_cjson", ["json.safe"] = "luaopen_cjson_safe"} do
  local f = assert(package.loadlib(p, open))
  package.preload[name] = function (...) local m = f(...) m._NAME = "json" return m end
end
