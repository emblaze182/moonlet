-- #t after changes at a sequence's end, with holes below it: any border
-- is right by the manual (§3.4.7), so this checks which one is answered.

local function show(name, t, ops)
  local out = {}
  for _, op in ipairs(ops) do
    if op == "pop" then t[#t] = nil
    elseif op == "push" then t[#t + 1] = true
    elseif op == "ins" then table.insert(t, true)
    elseif op == "rem" then table.remove(t) end
    out[#out + 1] = #t
  end
  print(name, table.concat(out, " "))
end

local function grown(n, holes)
  local t = {}
  for i = 1, n do t[i] = i end
  for _, h in ipairs(holes) do t[h] = nil end
  return t
end

local function times(op, n)
  local ops = {}
  for i = 1, n do ops[i] = op end
  return ops
end

local mix = {"pop", "pop", "push", "push", "push", "pop", "ins", "rem", "rem",
  "push", "pop", "pop", "pop"}
show("pops 40, holes 3 10", grown(40, {3, 10}), times("pop", 12))
show("pops 33, holes 2 5", grown(33, {2, 5}), times("pop", 12))
show("pops 100, hole 7", grown(100, {7}), times("pop", 12))
show("removes 40, holes 3 10", grown(40, {3, 10}), times("rem", 12))
show("removes 23, holes 3 5 8 11 12", grown(23, {3, 5, 8, 11, 12}), times("rem", 12))
show("mixed 40, holes 3 10", grown(40, {3, 10}), mix)
show("mixed 17, hole 2", grown(17, {2}), mix)
local pushed = {}
for i = 1, 30 do pushed[#pushed + 1] = i end
pushed[4], pushed[9] = nil, nil
show("pushed 30, holes 4 9", pushed, times("pop", 12))

-- Random appends, pops, inserts, removes and changes anywhere, each case
-- from its own seed.
local x
local function rnd(n) x = (x * 1103515245 + 12345) % 2147483648 return x % n + 1 end
for _, seed in ipairs{3, 116, 238, 322, 406, 526, 623, 716, 815, 958, 1040,
    1135, 1272, 1368, 1449, 1498, 1610, 1737, 1830, 1952, 2028, 2111, 2220,
    2330, 2435, 2503, 2648, 2727, 2847, 2922, 3082, 3173, 3267, 3366, 3427,
    3532, 3604, 3690, 3819, 3904} do
  x = seed
  local t, size = {}, rnd(40)
  for i = 1, size do t[i] = i end
  local line = {}
  for step = 1, 60 do
    local op = rnd(10)
    if op <= 3 then t[#t + 1] = step
    elseif op <= 5 then t[#t] = nil
    elseif op == 6 then table.insert(t, step)
    elseif op == 7 then if #t > 0 then table.remove(t) end
    elseif op == 8 then t[rnd(size + 8)] = nil
    else t[rnd(size + 8)] = step end
    line[#line + 1] = #t
  end
  print(seed, table.concat(line, " "))
end
