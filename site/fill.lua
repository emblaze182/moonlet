-- Prints a page of the site with its @NAMES@ filled in: the numbers from
-- site/data and tests/suite.expected, the chart made from them, and, for
-- @INCLUDE path@, a file. Run by site/build.sh: lua5.4 site/fill.lua <page>

local function lines(path)
  local f = assert(io.open(path))
  local list = {}
  for line in f:lines() do list[#list + 1] = line end
  f:close()
  return list
end

-- A file of site/data: its "# key: value" lines, and its other lines.
local function data(name)
  local d = {rows = {}}
  for _, line in ipairs(lines("site/data/" .. name)) do
    local key, value = line:match("^# (%a+): (.+)$")
    if key then d[key] = value elseif not line:find("^#") then d.rows[#d.rows + 1] = line end
  end
  return d
end

local function source(d)
  return ("Measured on %s with %s, on %s."):format(d.measured, d.version, d.machine)
end

-- Speed: the rows of ./run speed, the fastest against C Lua first.
local does = {}
for _, line in ipairs(data("benchmarks.txt").rows) do
  local name, text = line:match("^([%w_]+): (.+)$")
  does[name] = text
end
local speed = data("speed.txt")
local lua, json = {}, {}
for _, line in ipairs(speed.rows) do
  local name, c, m, ratio = line:match("^([%w_]+)%s+(%d+)%s+(%d+)%s+([%d.]+)x$")
  if name then
    local list = name:find("^json_") and json or lua
    list[#list + 1] = {name = name, does = assert(does[name], name), c = c, m = m, ratio = tonumber(ratio)}
  else
    assert(line:find("^bench "), "site/data/speed.txt: " .. line)
  end
end
for _, list in ipairs {lua, json} do
  table.sort(list, function(a, b)
    if a.ratio ~= b.ratio then return a.ratio < b.ratio end
    return a.name < b.name
  end)
end
local product, within = 1, 0
for _, b in ipairs(lua) do
  product = product * b.ratio
  if b.ratio <= 1.3 then within = within + 1 end
end
local mean = product ^ (1 / #lua)
-- A summary is shown only of all benchmarks: one of some would mislead.
local missing = #data("benchmarks.txt").rows - #lua - #json
if missing > 0 then
  io.stderr:write(("site/data/speed.txt lacks %d benchmarks: no summary of it is shown\n"):format(missing))
end

local function speed_table(list, other)
  local t = {"| Benchmark | What it does | " .. other .. " | moonlet | Ratio |", "|---|---|--:|--:|--:|"}
  for _, b in ipairs(list) do
    t[#t + 1] = ("| `%s` | %s | %s ms | %s ms | %.2f× |"):format(b.name, b.does, b.c, b.m, b.ratio)
  end
  return table.concat(t, "\n")
end

-- A bar for each benchmark, between its name and its ratio, and a line
-- where the other engine's time is. The table below it has the numbers.
local function chart(list, other)
  local most = math.max(1.2, list[#list].ratio)
  local line = 100 / most
  local t = {('<div class="bars" role="img" aria-label="Time against %s for %d benchmarks: the table below has the numbers" style="--line: %.2f%%">')
    :format(other, #list, line), ("<span></span><span><b>%s, 1.00×</b></span><span></span>"):format(other)}
  for _, b in ipairs(list) do
    t[#t + 1] = ('<span>%s</span><span class="track" title="%s: %s %s ms, moonlet %s ms"><i style="width: %.2f%%"></i></span><span>%.2f×</span>')
      :format(b.name, b.name, other, b.c, b.m, line * b.ratio, b.ratio)
  end
  t[#t + 1] = "</div>"
  return table.concat(t, "\n")
end

-- Memory: the rows of ./run mem, in KB: C Lua, the last commit, the tree.
local memory = data("memory.txt")
local holds = {}
for _, line in ipairs(memory.rows) do
  local name, c, m = line:match("^(.-)%s+([%d.]+)%s+[%d.]+%s+([%d.]+)%s+[%d.]+%s+[%d.]+$")
  if name then
    holds[#holds + 1] = {name = name, c = tonumber(c), m = tonumber(m)}
    holds[name] = holds[#holds]
  else
    assert(line:find("^case "), "site/data/memory.txt: " .. line)
  end
end
local function size(kb)
  if kb >= 1000 then return ("%.1f MB"):format(kb / 1024) end
  return ("%.0f KB"):format(kb)
end
local function held(name)
  local h = assert(holds[name], name)
  return size(h.m), size(h.c)
end

local passed = lines("tests/suite.expected")
for _, line in ipairs(passed) do passed.count = line:match("^suite: (%d+) passed") or passed.count end

local fresh, records = "fresh state, all libraries", "100,000 records {x=,y=,name=}"
local values = {
  SPEED_SOURCE = function() return source(speed) end,
  SPEED_CHART = function() return chart(lua, "C Lua") end,
  SPEED_TABLE = function() return speed_table(lua, "C Lua") end,
  JSON = function()
    if #json == 0 then return "" end
    return "## JSON\n\nmoonlet-json against lua-cjson 2.1.0.20, run by C Lua, in the same measurement:\n\n"
      .. chart(json, "lua-cjson") .. "\n\n" .. speed_table(json, "lua-cjson")
  end,
  MEMORY_SOURCE = function() return source(memory) end,
  MEMORY_TABLE = function()
    local t = {"| | C Lua | moonlet | Ratio |", "|---|--:|--:|--:|"}
    for _, h in ipairs(holds) do
      t[#t + 1] = ("| %s | %s | %s | %.2f× |"):format(h.name:gsub("{.*}", "`%0`"):gsub('"s"%.%.i', '`%0`'), size(h.c), size(h.m), h.m / h.c)
    end
    return table.concat(t, "\n")
  end,
  -- The landing page's figures.
  SPEED_FIGURE = function()
    if missing > 0 then return "" end
    return ("<div><dt>of C Lua’s time, the geometric mean of %d benchmarks (%.2f× to %.2f×)</dt><dd>%.2f×</dd></div>")
      :format(#lua, lua[1].ratio, lua[#lua].ratio, mean)
  end,
  SPEED_DATE = function()
    if missing > 0 then return "" end
    return ("Speed measured on %s with %s."):format(speed.measured, speed.version)
  end,
  SUITE = function() return passed.count end,
  FRESH = function() return (held(fresh)) end,
  FRESH_C = function() return (select(2, held(fresh))) end,
  RECORDS = function() return (held(records)) end,
  RECORDS_C = function() return (select(2, held(records))) end,
  MEMORY_DATE = function() return memory.measured end,
  -- The README's table, which the build compares with what stands there.
  README_NUMBERS = function()
    local t = {"| | moonlet | C Lua 5.4.7 |", "|---|--:|--:|"}
    if missing == 0 then
      t[#t + 1] = ("| Time, geometric mean of %d benchmarks (%s) | %.2f× | 1 |"):format(#lua, speed.measured, mean)
      t[#t + 1] = ("| Benchmarks within 1.3× of C Lua's time, or faster | %d of %d | |"):format(within, #lua)
    end
    t[#t + 1] = ("| The command-line runner's fresh state, all libraries (%s) | %s | %s |"):format(memory.measured, held(fresh))
    t[#t + 1] = ("| 100,000 records of three fields | %s | %s |"):format(held(records))
    t[#t + 1] = ("| Files of the official test suite that pass | %s of 32 | 32 |"):format(passed.count)
    return table.concat(t, "\n")
  end,
}

local page = table.concat(lines(arg[1]), "\n") .. "\n"
page = page:gsub("@INCLUDE ([^@\n]+)@", function(path) return (table.concat(lines(path), "\n")) end)
page = page:gsub("@([%u_]+)@", function(name) return tostring(assert(values[name], name)()) end)
io.write(page)
