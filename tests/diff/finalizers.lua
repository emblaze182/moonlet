-- __gc: when finalizers run, in what order, and what they see.

-- The last registered runs first; all have run when collectgarbage returns.
local log = {}
do
  local mt = {__gc = function(o) log[#log + 1] = o.name end}
  for i = 1, 5 do setmetatable({name = i}, mt) end
end
collectgarbage()
print("order:", table.concat(log, " "))

-- Resurrection: a finalizer may keep its object; it runs once.
local count = 0
do
  setmetatable({v = 42}, {__gc = function(o) count = count + 1; SAVED = o end})
end
collectgarbage()
print("saved:", SAVED and SAVED.v, count)
SAVED = nil
collectgarbage()
print("runs once:", count)

-- Weak values are cleared before the finalizer runs; weak keys only after.
local wv = setmetatable({}, {__mode = "v"})
local wk = setmetatable({}, {__mode = "k"})
do
  local o = setmetatable({}, {__gc = function(o)
    print("in __gc: weak value gone", wv[1] == nil, "weak key", wk[o])
  end})
  wv[1] = o
  wk[o] = "still here"
end
collectgarbage()
collectgarbage()
print("weak key after:", next(wk))

-- __gc must be in the metatable when it is set.
do
  local mt = {}
  setmetatable({}, mt)
  mt.__gc = function() print("never printed") end
end
collectgarbage()

-- A metatable whose __gc went away before collection.
do
  local mt = {__gc = function() print("never printed either") end}
  setmetatable({}, mt)
  mt.__gc = nil
end
collectgarbage()

-- Errors in finalizers are warnings, and the others still run.
warn("@on")
log = {}
do
  setmetatable({}, {__gc = function() log[#log + 1] = "a" end})
  setmetatable({}, {__gc = function() error("in a finalizer") end})
  setmetatable({}, {__gc = function() error({}) end})
  setmetatable({}, {__gc = true})
  setmetatable({}, {__gc = function() log[#log + 1] = "b" end})
end
collectgarbage()
print("after errors:", table.concat(log, " "))
warn("@off")

-- The collector is not reentrant: collectgarbage in a finalizer fails.
local inside
do
  setmetatable({}, {__gc = function() inside = {collectgarbage(), collectgarbage("count")} end})
end
collectgarbage()
print("inside a finalizer:", inside[1], inside[2])

-- Finalizers that make objects, and register more.
log = {}
do
  local mt
  mt = {__gc = function(o)
    log[#log + 1] = o.n
    if o.n < 3 then setmetatable({n = o.n + 1}, mt) end
  end}
  setmetatable({n = 1}, mt)
end
for _ = 1, 4 do collectgarbage() end
print("chain:", table.concat(log, " "))

-- Many objects with finalizers, collected by the normal pace.
local finalized = 0
do
  local mt = {__gc = function() finalized = finalized + 1 end}
  for i = 1, 20000 do setmetatable({i}, mt) end
end
collectgarbage()
print("many:", finalized)
-- Finalizer order and rules in full collections (probed against C Lua).
local log = {}
local function fin(name) return {__gc = function(o) log[#log + 1] = name .. (o.tag or "") end} end
do
  for i = 1, 5 do setmetatable({tag = i}, fin("a")) end
  collectgarbage() collectgarbage()
  print("plain", table.concat(log, " ")) log = {}
end
do
  local keep = {}
  for i = 1, 6 do local o = setmetatable({tag = i}, fin("b")) if i % 2 == 0 then keep[#keep + 1] = o end end
  collectgarbage() print("half", table.concat(log, " ")) log = {}
  keep = nil collectgarbage() print("rest", table.concat(log, " ")) log = {}
end
do
  local saved
  setmetatable({tag = 1}, {__gc = function(o) log[#log + 1] = "resurrect" saved = o end})
  collectgarbage() print("first", table.concat(log, " "), saved and saved.tag) log = {}
  saved = nil collectgarbage() print("second", table.concat(log, " ")) log = {}
end
do
  local a = setmetatable({tag = "A"}, fin("x"))
  local b = setmetatable({tag = "B", ref = a}, fin("x"))
  a.ref = b
  a, b = nil, nil
  collectgarbage() print("cycle", table.concat(log, " ")) log = {}
end
do
  setmetatable({}, {__gc = function() log[#log + 1] = "outer" setmetatable({}, {__gc = function() log[#log + 1] = "inner" end}) end})
  collectgarbage() print("nested1", table.concat(log, " ")) log = {}
  collectgarbage() print("nested2", table.concat(log, " ")) log = {}
end
do
  local mt = {}
  local o = setmetatable({}, mt)
  mt.__gc = function() log[#log + 1] = "late" end
  o = nil collectgarbage() print("late-gc-field", table.concat(log, " ")) log = {}
  local mt2 = {__gc = true}
  local o2 = setmetatable({}, mt2)
  mt2.__gc = function() log[#log + 1] = "replaced" end
  o2 = nil collectgarbage() print("replaced", table.concat(log, " ")) log = {}
  local mt3 = {__gc = function() log[#log + 1] = "removed" end}
  local o3 = setmetatable({}, mt3) mt3.__gc = nil o3 = nil collectgarbage() print("removed", table.concat(log, " ")) log = {}
end
do
  local weak = setmetatable({}, {__mode = "v"})
  local wk = setmetatable({}, {__mode = "k"})
  local o = setmetatable({tag = "w"}, {__gc = function(o) log[#log + 1] = "fin:" .. tostring(weak[1] == nil) .. tostring(wk[o] ~= nil) end})
  weak[1] = o wk[o] = true o = nil
  collectgarbage() print("weak", table.concat(log, " "), weak[1], next(wk) == nil) log = {}
  collectgarbage() print("weak2", next(wk) == nil)
end
do
  local t = {}
  for i = 1, 3 do t[i] = setmetatable({tag = i}, {__gc = function(o) log[#log + 1] = "t" .. o.tag error("e" .. o.tag) end}) end
  t = nil collectgarbage() print("errors", table.concat(log, " ")) log = {}
end
print(collectgarbage("count") > 0, collectgarbage("isrunning"), collectgarbage("step", 0) ~= nil)
