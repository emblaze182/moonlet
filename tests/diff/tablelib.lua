-- The table functions on tables with metamethods, as C Lua 5.4 runs them:
-- which metamethods each calls and in what order, what it returns, its
-- messages, and what a traceback shows from inside one.

-- A proxy of `n` elements, 10, 20, ..., that logs what is asked of it;
-- `length` is what its `__len` gives, `n` unless given.
local log
local function proxy(n, length, name)
  local store = {}
  for i = 1, n do store[i] = i * 10 end
  name = name or ""
  return setmetatable({}, {
    __index = function(_, k) log[#log + 1] = name .. "get" .. k return store[k] end,
    __newindex = function(_, k, v) log[#log + 1] = name .. "set" .. k .. "=" .. tostring(v) store[k] = v end,
    __len = function() log[#log + 1] = name .. "len" if length ~= nil then return length end return n end,
  }), store
end
local function text(v) local s = type(v) return (s == "table" or s == "function") and s or tostring(v) end
local function show(name, ...)
  local t = table.pack(...)
  for i = 1, t.n do t[i] = text(t[i]) end
  print(name, table.unpack(t, 1, t.n))
end
-- Calls table[f] on a proxy: its results, then the calls it made.
local function try(p, f, ...)
  log = {}
  show(f, pcall(table[f], p, ...))
  print("", table.concat(log, " "))
end
local function on3(...) try(proxy(3), ...) end
local big, small = math.maxinteger, math.mininteger

-- insert: the length first, then the count of arguments and the position.
on3("insert", 99) on3("insert", 1, 99) on3("insert", 3, 99) on3("insert", 4, 99)
on3("insert", 5, 99) on3("insert", 0, 99) on3("insert", "x", 99) on3("insert", 1.5, 99) on3("insert", nil, nil)
on3("insert") on3("insert", 1, 2, 3) on3("insert", "2", 1) on3("insert", 2.0, 1) on3("insert", 1, nil) on3("insert", nil)
for _, n in ipairs{big, -1, -5} do try(proxy(1, n), "insert", 9) end
try(proxy(1, big), "insert", big, 9) try(proxy(1, big), "insert", 5, 9)
try(proxy(1, -1), "insert", 0, 9) try(proxy(1, -5), "insert", -4, 9) try(proxy(1, -5), "insert", -6, 9)

-- remove: the last is set to nil whatever the position.
on3("remove") on3("remove", nil) on3("remove", 1) on3("remove", 2) on3("remove", 3) on3("remove", 4)
on3("remove", 5) on3("remove", 0) on3("remove", "x") on3("remove", false) on3("remove", "1") on3("remove", 2, 3, 4)
for _, pos in ipairs{0, 1, 2} do try(proxy(0), "remove", pos) end
try(proxy(0), "remove") try(proxy(0, -1), "remove") try(proxy(1, -5), "remove", -5) try(proxy(1, -5), "remove", -7) try(proxy(1, big), "remove")

-- move: onto itself both ways, between two proxies, and to and from plain tables.
on3("move", 1, 3, 2) on3("move", 2, 3, 1) on3("move", 2, 3, 2) on3("move", 2, 1, 2) on3("move", 1, 3, 4) on3("move", 1, 1, 2)
on3("move", 1, 3, big) on3("move", -1, big, 2) on3("move", "x") on3("move", 1, "x") on3("move", 1, 1, "x") on3("move", 1, 1, 1, 5)
on3("move", big - 1, big, 1) on3("move", 1, 2, small) on3("move", small, small + 1, 1) on3("move", "1", 2.0, "3")
for _, r in ipairs{{1, 3, 2}, {1, 3, 1}, {2, 3, 1}, {1, 3, 4}, {2, 1, 2}} do
  for _, eq in ipairs{"none", true, false} do
    log = {}
    local a, b = proxy(3, nil, "a"), proxy(3, nil, "b")
    if eq ~= "none" then getmetatable(a).__eq = function() log[#log + 1] = "eq" return eq end end
    local ok, r2 = pcall(table.move, a, r[1], r[2], r[3], b)
    print("move a b", eq, ok, rawequal(r2, b), table.concat(log, " "))
    log = {} table.move(a, r[1], r[2], r[3], a) print("", table.concat(log, " "))
  end
end
do
  log = {}
  local p, store = proxy(3)
  show("from", table.unpack(table.move(p, 1, 3, 2, {7})))
  table.move({7, 8, 9}, 1, 3, 2, p) show("to", table.unpack(store))
  print("", table.concat(log, " "))
  -- Plain elements, `__eq` alone in the metatable.
  local calls = 0
  local mt = {__eq = function() calls = calls + 1 return true end}
  local x, y = setmetatable({1, 2, 3}, mt), setmetatable({4, 5, 6}, mt)
  table.move(x, 1, 3, 2, y) show("eq alone", calls, table.unpack(y))
end

-- concat: the length first, always; then the arguments.
on3("concat") on3("concat", "-") on3("concat", "-", 2) on3("concat", "-", 2, 2) on3("concat", "-", 1, 4) on3("concat", "-", 4, 1)
on3("concat", {}) on3("concat", "", "x") on3("concat", "", 1, "x") on3("concat", "", 1.5) on3("concat", 7) on3("concat", "-", 1.0, "2")
on3("concat", nil, nil, nil) on3("concat", "", big - 1, big) on3("concat", "", big, small)
do
  local values = {1, 2.0, -0.0, 1e100, small, "s", ""}
  local p = setmetatable({}, {__index = function(_, k) return values[k] end, __len = function() return 7 end})
  print(table.concat(p, 0.5), table.concat(p), table.concat(p, ", ", 6))
  for _, bad in ipairs{false, {}, print, setmetatable({}, {__name = "My"}), setmetatable({}, {__tostring = function() return "x" end})} do
    show("bad value", pcall(table.concat, {"a", bad, "b"}))
    show("bad value", pcall(table.concat, setmetatable({}, {__len = function() return 3 end, __index = function(_, k) return k == 2 and bad or "v" end})))
  end
  -- Longer than any buffer begins.
  local long = table.concat(setmetatable({}, {__len = function() return 3000 end, __index = function(_, k) return k end}), ",")
  print(#long, long:sub(-10))
end

-- unpack: the positions first; the length only when there is no last one.
on3("unpack") on3("unpack", 2) on3("unpack", 2, 5) on3("unpack", 3, 1) on3("unpack", "x") on3("unpack", 1, "x") on3("unpack", "1", 2.0)
on3("unpack", 1.5) on3("unpack", 1, 1e8) on3("unpack", small, big) on3("unpack", big - 1, big) on3("unpack", 4) on3("unpack", 3, 3)
do
  local some = setmetatable({}, {__index = function(_, k) if k ~= 2 then return k, k, k end end})
  show("unpack", table.unpack(some, 1, 3))
  print(select("#", table.unpack(some, 1, 500)), (select(500, table.unpack(some, 1, 500))))
  show("wanted", (table.unpack(some, 5, 9)))
  local function tail(...) return table.unpack(...) end
  show("tail", tail(some, 1, 3))
end

-- What `__len` gives: an integer, or what converts to one.
for _, n in ipairs{"2", "0x2", 2.0, "x", 2.5, true, {}, print} do
  for _, f in ipairs{"insert", "remove", "concat", "unpack"} do print(text(n)) try(proxy(2, n), f, f == "insert" and 9 or nil) end
end

-- Tables as `__index` and `__newindex`, and chains of them.
do
  local function mk() local s = {10, 20, 30} return setmetatable({}, {__index = s, __newindex = s, __len = function() return #s end}), s end
  local p, s = mk() table.insert(p, 40) table.insert(p, 1, 5) show("insert", rawlen(p), table.unpack(s))
  p, s = mk() show("remove", table.remove(p, 1), table.remove(p), rawlen(p), table.unpack(s))
  p, s = mk() show("move", table.move(p, 1, 3, 2) == p, rawlen(p), table.unpack(s))
  p = mk() show("concat", table.concat(p, ",")) show("unpack", table.unpack(p))
  log = {}
  local last = proxy(2, nil, "last ")
  local mid = setmetatable({}, {__index = last, __newindex = last})
  local top = setmetatable({}, {__index = mid, __newindex = mid, __len = function() return 2 end})
  show("chain", table.unpack(top)) table.insert(top, 1, "n") show("chain", table.remove(top, 1), table.concat(top, "+", 1, 1))
  print(table.concat(log, " "))
  -- A handler gets the table of its own level, and these arguments.
  local inner = {}
  setmetatable(inner, {
    __index = function(...) show("index", select("#", ...), rawequal(..., inner)) return 1 end,
    __newindex = function(...) show("newindex", select("#", ...), rawequal(..., inner)) end,
  })
  local outer = {}
  setmetatable(outer, {__index = inner, __newindex = inner, __len = function(...) show("len", select("#", ...), rawequal(..., outer)) return 1 end})
  table.insert(outer, 1, 1) table.remove(outer) table.unpack(outer)
  -- Some elements in the table itself, and a metatable with nothing in it.
  local holes = setmetatable({1, nil, 3}, {__index = function(_, k) return "i" .. k end})
  print(table.concat(holes, ",", 1, 4), table.unpack(holes, 1, 4))
  local t = setmetatable({1, 2, 3}, {}) table.insert(t, 1, 0) table.insert(t, 4) table.move(t, 1, 5, 2)
  print(table.remove(t, 1), table.remove(t), table.concat(t, ","), table.unpack(t))
  -- The table loses its metatable on the way.
  local ch = setmetatable({1, 2, 3}, {__len = function(t) setmetatable(t, nil) return 2 end}) print(table.concat(ch, ","))
  -- Library functions as metamethods, and values that can be called.
  local store = {1, 2, 3}
  local raw = setmetatable({}, {__index = function(_, k) return rawget(store, k) end, __len = function() return #store end, __newindex = function(_, ...) rawset(store, ...) end})
  table.insert(raw, 2, "x") print(table.concat(raw, ","))
  local n = setmetatable({1, 2, 3}, {__len = rawlen, __index = rawget, __newindex = rawset}) table.insert(n, 1, 0) print(table.remove(n), table.concat(n, ","), table.unpack(n, 0, 5))
  show("callable", pcall(table.unpack, setmetatable({}, {__len = setmetatable({}, {__call = function(...) return select("#", ...) end})})))
end

-- Handlers that cannot be used: no position, whoever calls.
local two = function() return 2 end
local loop = {} setmetatable(loop, {__index = loop, __newindex = loop})
for _, c in ipairs{
  {"unpack", {__index = 5, __len = two}}, {"concat", {__index = 5, __len = two}}, {"remove", {__index = true, __len = two}}, {"move", {__index = 5}, 1, 1, 1},
  {"insert", {__newindex = 5}, 1}, {"insert", {__newindex = true, __len = two}, 1, 1}, {"insert", {__newindex = "abc"}, 1}, {"unpack", {__index = "abc", __len = two}},
  {"unpack", {__len = 5}}, {"insert", {__len = {}}, 1}, {"concat", {__len = "x"}}, {"remove", {__len = true}},
  {"insert", {__index = loop, __newindex = loop}, 1}, {"unpack", {__index = loop}, 1, 1},
} do
  local t = setmetatable({}, c[2])
  show(c[1], pcall(table[c[1]], t, table.unpack(c, 3)))
  show(c[1], pcall(function() local r = table[c[1]](t, table.unpack(c, 3)) end))
end
for _, v in ipairs{5, true, "abc", print} do
  show("unpack", pcall(table.unpack, v)) show("unpack", pcall(table.unpack, v, 1, 2)) show("unpack", pcall(function() table.unpack(v, 1, 1) end))
  show("concat", pcall(table.concat, v)) show("move", pcall(table.move, v, 1, 1, 1)) show("move", pcall(table.move, {1}, 1, 1, 1, v))
end
show("unpack nil", pcall(table.unpack)) show("unpack nil", pcall(table.unpack, nil, 1, 1)) show("unpack nil", pcall(function() table.unpack() end))

-- The functions' own errors: the place of the call, when Lua code made it, and the name it used.
do
  local p, q = setmetatable({}, {__len = two}), setmetatable({}, {__len = function() return "x" end})
  local insert = table.insert
  local o = setmetatable({insert = table.insert, remove = table.remove, concat = table.concat}, {__len = two})
  for _, f in ipairs{
    function() table.insert(q, 1) end, function() table.remove(q) end, function() table.concat(q) end, function() return (table.unpack(q)) end,
    function() table.insert(p) end, function() table.insert(p, 9, 1) end, function() insert(p, "x", 1) end, function() table.remove(p, 9) end,
    function() table.remove(p, {}) end, function() table.concat(p) end, function() table.concat(p, {}) end, function() table.unpack(p, 1, 1e8) end,
    function() table.move(p, 1, 2, big) end, function() table.move(p, -1, big, 1) end, function() return table.insert(p) end,
    function() o:insert(9, 1) end, function() o:remove(9) end, function() o:concat({}) end, function() o:concat() end, function() o:concat("", "x") end,
  } do
    print(pcall(f))
  end
end

-- An error raised in a metamethod goes through as it is.
do
  local E = {}
  for _, w in ipairs{"__index", "__newindex", "__len", "__eq"} do
    local mt = {__len = two, __index = function() return 1 end, __newindex = function() end}
    mt[w] = function() error(E) end
    local t, u = setmetatable({}, mt), setmetatable({}, mt)
    for _, c in ipairs{{"insert", 1, 1}, {"remove", 1}, {"concat"}, {"unpack"}, {"move", 1, 2, 2, u}} do
      local ok, e = pcall(table[c[1]], t, table.unpack(c, 2))
      print(w, c[1], ok, rawequal(e, E))
    end
    mt[w] = function() error("text") end
    print(pcall(function() table.move(t, 1, 2, 2, u) table.insert(t, 1, 1) end))
  end
end

-- Values of other types with metamethods.
debug.setmetatable(0, {__index = function(n, k) return n + k end, __len = function() return 3 end, __newindex = function(n, k, v) print("set", n, k, v) end})
show("number", table.unpack(5)) show("number", table.concat(5, ",")) table.insert(5, "v") table.insert(5, 1, "v") show("number", table.remove(5, 2))
show("number", table.unpack(table.move(5, 1, 2, 1, {}))) show("number", table.move({1, 2}, 1, 2, 1, 7))
debug.setmetatable(0, {__index = function(n, k) return n + k end})
show("number", pcall(table.concat, 5)) show("number", pcall(table.unpack, 5)) show("number", pcall(table.move, {1}, 1, 1, 1, 5))
debug.setmetatable(0, nil)

-- Metamethods that call the table functions again, deep.
do
  local depth = 0
  local deep = setmetatable({}, {
    __len = function(t) depth = depth + 1 if depth < 50 then return #table.pack(table.unpack(t)) + 1 end return 1 end,
    __index = function(_, k) return table.concat({k, k}, "-") end,
  })
  print(select("#", table.unpack(deep)), (table.unpack(deep)))
end

-- Inside a metamethod, the table function is one C frame under it, and the metamethod has no name.
do
  local function look(name, event, f)
    local mt = {__len = function() return 3 end, __index = function(_, k) return k end, __newindex = function() end}
    local old, done = mt[event], false
    mt[event] = function(...)
      if not done then
        done = true
        print(name, event, debug.traceback("at"))
        local one, two, three = debug.getinfo(1, "nSl"), debug.getinfo(2, "nSlf"), debug.getinfo(3, "nSl")
        print(one.name, one.namewhat, one.what, one.currentline)
        print(two.name, two.namewhat, two.what, two.short_src, two.currentline, two.func == table[name])
        print(three.name, three.namewhat, three.what, three.currentline)
      end
      return old(...)
    end
    f(setmetatable({}, mt))
  end
  for _, e in ipairs{"__len", "__index", "__newindex"} do look("insert", e, function(p) table.insert(p, 1, 1) end) end
  for _, e in ipairs{"__len", "__index", "__newindex"} do look("remove", e, function(p) local x = table.remove(p, 1) end) end
  for _, e in ipairs{"__index", "__newindex"} do look("move", e, function(p) local x = table.move(p, 1, 2, 3) end) end
  for _, e in ipairs{"__len", "__index"} do look("concat", e, function(p) local x = table.concat(p) end) end
  for _, e in ipairs{"__len", "__index"} do look("unpack", e, function(p) local x = table.unpack(p) end) end
  look("insert", "__len", function(p) return table.insert(p, 1) end)
  look("insert", "__len", function(p) pcall(table.insert, p, 1) end)
  look("insert", "__len", function(p) local myname = table.insert myname(p, 1) end)
  -- And at errors: in the metamethod, of the function itself, and of the access.
  local function trace(f) print((select(2, xpcall(f, debug.traceback)))) end
  trace(function() table.insert(setmetatable({}, {__len = function() error("boom") end}), 1) end)
  trace(function() table.insert(setmetatable({}, {__len = function() return "x" end}), 1) end)
  trace(function() table.insert(setmetatable({}, {__newindex = 5}), 1) end)
  trace(function() table.insert(setmetatable({}, {__len = two, __newindex = 5}), 1) end)
  trace(function() local s = table.concat(setmetatable({}, {__len = two, __index = function() return {} end})) end)
end

-- The collector runs in the metamethods: what a function holds stays.
do
  local function gc(p) local mt = getmetatable(p) for k, f in pairs(mt) do mt[k] = function(...) collectgarbage() return f(...) end end return p end
  local function fresh(n) local s = {} for i = 1, n do s[i] = "v" .. i end
    return gc(setmetatable({}, {__index = function(_, k) return s[k] and s[k] .. "" end, __newindex = function(_, k, v) s[k] = v end, __len = function() return #s end})), s end
  local p, s = fresh(5) table.insert(p, 2, "new" .. #s) print(table.concat(s, ","))
  p, s = fresh(5) print(table.remove(p, 2), table.concat(s, ","))
  p, s = fresh(5) print(table.unpack(p)) print(table.concat(p, "<" .. #s .. ">"))
  print(table.concat(table.move(p, 1, 5, 1, {}), ","))
  print(table.concat(fresh(4), 1.5))
end
