-- References moved while the incremental collector is marking. Automatic
-- collection is stopped; each trial sets up objects while the collector
-- rests (so the next cycle has not reached them), runs `c` small steps of
-- a cycle, makes the move, and finishes the cycle in steps only (a full
-- collection would start over). Over many values of `c` the move lands at
-- every point of a cycle. An object the collector misses is freed while
-- still reachable: the sums come out wrong, or a debug build panics on the
-- stale reference.

-- C Lua 5.4.7 starts in generational mode, whose steps never end a cycle.
collectgarbage("incremental")
collectgarbage("stop")
local function step() return collectgarbage("step", 1) end

local function trial(c, setup, move, check)
  collectgarbage()
  setup()
  for _ = 1, c do step() end
  move()
  repeat until step()
  return check()
end

local total = 0
for c = 1, 120 do
  -- Table barrier: objects moved from a table not yet traced into one
  -- already traced. The collector takes the last pushed first: B, then
  -- the filler (many steps of work), then A.
  total = total + trial(c, function()
    local fill = {}
    for i = 1, 2000 do fill[i] = {} end
    P = {{}, fill, {}}
    for i = 1, 200 do P[1][i] = {v = 1} end
  end, function()
    local a, b = P[1], P[3]
    for i = 1, 200 do b[i], a[i] = a[i], nil end
  end, function()
    local s = 0
    for i = 1, 200 do s = s + P[3][i].v end
    return s
  end)

  -- Upvalue barrier: closed upvalues given objects whose other reference
  -- goes. In one table, the holders after the closures: the collector
  -- takes the last pushed first, so it reaches the upvalues first.
  total = total + trial(c, function()
    T = {}
    for k = 1, 100 do T[k] = {{v = 1}} end
    for k = 1, 100 do
      local holder = false
      T[100 + k] = function(x) if x then holder = x end return holder end
    end
  end, function()
    for k = 1, 100 do T[100 + k](T[k][1]); T[k][1] = nil end
  end, function()
    local s = 0
    for k = 1, 100 do s = s + T[100 + k]().v end
    return s
  end)

  -- A metatable set from an object whose other reference goes: the
  -- objects traced first, then the filler, then the metatables.
  total = total + trial(c, function()
    local fill = {}
    for i = 1, 2000 do fill[i] = {} end
    P = {{}, fill, {}}
    for k = 1, 100 do P[3][k] = {}; P[1][k] = {__index = {v = 1}} end
  end, function()
    for k = 1, 100 do setmetatable(P[3][k], P[1][k]); P[1][k] = nil end
  end, function()
    local s = 0
    for k = 1, 100 do s = s + P[3][k].v end
    return s
  end)

  -- An open upvalue closed while marking: its value leaves a stack the
  -- collector takes only at the end, for an upvalue it has reached.
  total = total + trial(c, function()
    local fill = {}
    for i = 1, 2000 do fill[i] = {} end
    P = {{}, fill, {}}
    for k = 1, 50 do
      local co = coroutine.wrap(function(x)
        local held = x
        P[3][k] = function() return held end
        coroutine.yield()
      end)
      co({v = 1})
      P[1][k] = co
    end
  end, function()
    for k = 1, 50 do P[1][k]() end
  end, function()
    local s = 0
    for k = 1, 50 do s = s + P[3][k]().v end
    return s
  end)

  -- A large table traced in parts while keys move from its hash part to
  -- its array part: the keys after a hole go in first (to the hash part),
  -- then the array part grows up to the hole, and the move fills it.
  total = total + trial(c, function()
    BIG = {}
    for i = 3002, 3100 do BIG[i] = {v = 1} end
    for i = 1, 3000 do BIG[i] = {v = 1} end
  end, function()
    BIG[3001] = {v = 1}
  end, function()
    local s = 0
    for _, o in pairs(BIG) do s = s + o.v end
    return s
  end)

  -- The same with rehashes: new keys rebuild the hash part.
  total = total + trial(c, function()
    BIG = {}
    for i = 1, 2000 do BIG["k" .. i] = {v = 1} end
  end, function()
    for i = 1, 3000 do BIG[-i] = 0 end
  end, function()
    local s = 0
    for k, o in pairs(BIG) do if type(o) == "table" then s = s + o.v end end
    return s
  end)
end
collectgarbage("restart")
print(total)
