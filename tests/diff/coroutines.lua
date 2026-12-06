-- Coroutines, compared with C Lua by ./run diff.
local function gen(n) return coroutine.wrap(function() for i = 1, n do coroutine.yield(i) end end) end
local t = {} for v in gen(5) do t[#t + 1] = v end print(table.concat(t, ","))
local co = coroutine.create(function(a, b)
  print("start", a, b)
  local c = coroutine.yield(a + b)
  print("got", c)
  local d, e = coroutine.yield(c * 2)
  print("got", d, e)
  return "done", d + e
end)
print(coroutine.resume(co, 1, 2))
print(coroutine.status(co))
print(coroutine.resume(co, 10))
print(coroutine.resume(co, 3, 4))
print(coroutine.status(co), coroutine.resume(co))
-- Errors.
local bad = coroutine.create(function() local x = nil; return x.y end)
print(coroutine.resume(bad))
print(coroutine.status(bad), coroutine.close(bad))
print(pcall(coroutine.wrap(function() error("boom") end)))
print(select("#", pcall(coroutine.wrap(function() error({}) end))), type(select(2, pcall(coroutine.wrap(function() error({}) end)))))
-- Yield across pcall, metamethods and iterators.
local p = coroutine.wrap(function()
  local ok, v = pcall(function() local r = coroutine.yield("in pcall") return r * 2 end)
  coroutine.yield(ok, v)
  local mt = {__index = function(_, k) return coroutine.yield("index " .. k) end}
  local obj = setmetatable({}, mt)
  coroutine.yield("value", obj.foo)
  local function iter(_, i) if i < 3 then coroutine.yield("iter " .. i) return i + 1 end end
  for i in iter, nil, 0 do end
  return "end"
end)
print(p()) print(p(21)) print(p()) print(p("FOO")) print(p()) print(p()) print(p()) print(p())
-- Status, running, isyieldable.
print(coroutine.isyieldable(), select(2, coroutine.running()))
local inner = coroutine.create(function()
  print(coroutine.isyieldable(), coroutine.status(coroutine.running()), select(2, coroutine.running()))
  return 1
end)
print(coroutine.resume(inner))
-- Nested coroutines: normal status.
local outer
outer = coroutine.create(function()
  local c2 = coroutine.create(function() print("outer is", coroutine.status(outer)) coroutine.yield() end)
  coroutine.resume(c2)
  print("c2 is", coroutine.status(c2))
end)
coroutine.resume(outer)
-- Closures over a coroutine's locals, used after it yields and finishes.
local get, set
local c3 = coroutine.create(function()
  local x = 1
  get = function() return x end
  set = function(v) x = v end
  coroutine.yield()
  x = x + 100
  coroutine.yield()
end)
coroutine.resume(c3) print(get()) set(5) print(get()) coroutine.resume(c3) print(get()) coroutine.resume(c3) print(get(), coroutine.status(c3))
-- Refusals.
print(coroutine.resume(co))
print(pcall(coroutine.yield, 1))
print(coroutine.resume(coroutine.running()))
print(pcall(coroutine.resume, 1))
print(coroutine.close(coroutine.create(print)))
local ok, msg = pcall(coroutine.close, coroutine.running()) print(ok, msg)
-- Many coroutines, collected.
local count = 0
for i = 1, 2000 do local c = coroutine.wrap(function(a) count = count + coroutine.yield(a) end) c(i) c(1) end
print(count)
-- table.sort with a yielding comparator is an error in C; plain sort works.
print(coroutine.wrap(function() local s = {3, 1, 2} table.sort(s) return table.concat(s) end)())
for _, f in ipairs{"resume","status","close","isyieldable","wrap","create"} do print(f, pcall(coroutine[f], 1)) end
-- A coroutine killed by error(nil) died by an error all the same.
do
  local co = coroutine.create(function() error(nil) end)
  print(coroutine.resume(co))
  print(coroutine.status(co), coroutine.close(co))
  print(coroutine.close(co))
  local co2 = coroutine.create(function() local t <close> = setmetatable({}, {__close = function() end}) error(nil) end)
  print(coroutine.resume(co2))
  print(coroutine.close(co2))
end
-- Upvalues shared between coroutines and the main code, closed when a coroutine ends.
local shared = 0
local co = coroutine.create(function()
  local own = 10
  local function bump() shared = shared + 1 own = own + 1 return own end
  coroutine.yield(bump)
  shared = shared * 100
  coroutine.yield(own)
  return bump
end)
local _, bump = coroutine.resume(co)
print(bump(), shared, bump(), shared)
print(coroutine.resume(co))
print(shared)
local _, bump2 = coroutine.resume(co)
print(coroutine.status(co), bump2(), bump2(), shared)
local fs = {}
local gen = coroutine.wrap(function() for i = 1, 3 do fs[i] = function() return i end coroutine.yield(i) end end)
gen() gen() gen()
print(fs[1](), fs[2](), fs[3]())
local acc = coroutine.wrap(function(x) local total = 0 while true do total = total + x x = coroutine.yield(function() return total end) end end)
local get1 = acc(1) local get2 = acc(5) local get3 = acc(10)
print(get1(), get2(), get3())
local closers = {}
local c2 = coroutine.create(function()
  local v <close> = setmetatable({}, {__close = function() closers[#closers + 1] = "closed" end})
  local captured = "kept"
  coroutine.yield(function() return captured end)
end)
local _, get = coroutine.resume(c2)
print(coroutine.close(c2), get(), table.concat(closers, ","), coroutine.status(c2))
-- Results a resumer's stack cannot take: resume returns false and a message, wrap raises it.
local function holding(f, ...) local a, b = f() return a, b end
local co = coroutine.create(function() return table.unpack({}, 1, 600000) end)
print(holding(function() return coroutine.resume(co) end, table.unpack({}, 1, 500000)))
print(coroutine.status(co))
local w = coroutine.wrap(function() return table.unpack({}, 1, 600000) end)
print(holding(function() return pcall(w) end, table.unpack({}, 1, 500000)))
-- Values through resume and yield: none, a few, many; to callers that
-- want all of them, or a fixed number (padded with nils, or cut).
do
  local function counts(...) return select("#", ...), (select(select("#", ...) > 0 and -1 or 1, ...)) end
  for _, n in ipairs{0, 1, 2, 5, 300} do
    local co = coroutine.create(function(...)
      local got = {counts(...)}
      while true do got = {counts(coroutine.yield(table.unpack(got)))} end
    end)
    local args = {} for i = 1, n do args[i] = i * 3 end
    print(n, coroutine.resume(co, table.unpack(args)))
    print(n, coroutine.resume(co, table.unpack(args)))
    local w = coroutine.wrap(function(...)
      local a, b, c = coroutine.yield(...)
      print("in", a, b, c)
      local x = coroutine.yield(select("#", ...))
      return x
    end)
    local a, b, c = w(table.unpack(args))
    print("out", a, b, c)
    print("one", (w(table.unpack(args))))
    print("all", counts(w(table.unpack(args, 1, n))))
  end
end
-- `yield` as a metamethod: its results go where the operation puts them.
do
  local co = coroutine.wrap(function()
    local obj = setmetatable({}, {
      __index = coroutine.yield, __lt = coroutine.yield, __le = coroutine.yield,
      __concat = coroutine.yield, __eq = coroutine.yield, __len = coroutine.yield,
      __add = coroutine.yield, __call = coroutine.yield, __unm = coroutine.yield,
    })
    local other = setmetatable({}, getmetatable(obj))
    local r = {}
    r[#r + 1] = obj.key
    r[#r + 1] = tostring(obj < 1)
    r[#r + 1] = tostring(1 <= obj)
    r[#r + 1] = "a" .. obj .. "b" .. "c"
    r[#r + 1] = tostring(obj == other)
    r[#r + 1] = #obj
    r[#r + 1] = obj + 1
    r[#r + 1] = select("#", obj(1, 2))
    r[#r + 1] = -obj
    if obj < 2 then r[#r + 1] = "then" else r[#r + 1] = "else" end
    return table.concat(r, " ")
  end)
  local replies = {"K", false, true, "X", true, 7, 40, "c1", -1, false, "END"}
  local i = 0
  local out = co()
  while type(out) ~= "string" or out:find(" ") == nil do
    i = i + 1
    out = co(replies[i])
  end
  print(i, out)
end
-- A `wrap` function as a metamethod: its results, as an operation's.
do
  local function w(v)
    return coroutine.wrap(function(...) while true do coroutine.yield(v) end end)
  end
  local mt = {__index = w("idx"), __lt = w(true), __le = w(false), __concat = w("CAT"),
              __len = w(42), __unm = w(-5), __eq = w(true), __call = w("called")}
  local o, p = setmetatable({}, mt), setmetatable({}, mt)
  print(o.x, o < p, o <= p, "a" .. o .. "b" .. "c", #o, -o, o == p, o())
  if o < p then print("lt") end
  if o <= p then print("le") else print("not le") end
end
-- Hooks see the calls and returns of resume, yield and wrap functions.
do
  local log = {}
  local co = coroutine.wrap(function(a)
    debug.sethook(function(e) local i = debug.getinfo(2, "n") log[#log + 1] = e .. ":" .. tostring(i and i.name) end, "cr")
    local b = coroutine.yield(a + 1)
    local c = coroutine.yield(b + 1)
    debug.sethook()
    return c + 1
  end)
  local r1 = co(1) local r2 = co(10) local r3 = co(100)
  print(r1, r2, r3)
  print(table.concat(log, " "))
  log = {}
  debug.sethook(function(e) local i = debug.getinfo(2, "n") log[#log + 1] = e .. ":" .. tostring(i and i.name) end, "cr")
  local g = coroutine.wrap(function() for i = 1, 2 do coroutine.yield(i) end end)
  local x = g() + g()
  debug.sethook()
  print(x, table.concat(log, " "))
end
