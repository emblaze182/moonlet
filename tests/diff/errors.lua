-- Error messages, compared with C Lua by ./run diff.
local function try(src) local f, e = load(src) if not f then print("syntax", e) return end print(pcall(f)) end
try("for i = {}, 10 do end")
try("for i = 1, 10, print do end")
try("for i = 1, 'x' do end")
try("for i = '1', 2 do io.write(i, ' ') end print()")
try("for i = 1, 3, 0 do end")
try("local a = setmetatable({}, {__add = 34}) return a + 1")
try("local a = setmetatable({}, {__lt = {}}) return a < a")
try("local a = setmetatable({}, {__index = 5}) return a.x")
try("return #nil")
try("local t = {} t.x.y = 1")
try("local s = 'x' return s.y.z")
try("return math.huge << 1")
try("return 1.5 | 2")
try("return 1 // 0")
try("return 1 % 0")
try("return {} .. 'x'")
try("return 'x' .. nil")
try("return nil > 1")
try("return {} < {}")
try("undefined_function()")
try("local t = {} t:nomethod()")
try("string.rep()")
try("('x'):rep({})")
try("return math.max()")
try("error('plain')")
try("error('level2', 2)")
print(select(2, pcall(error, {})) ~= nil, type(select(2, pcall(error, {}))))
try("error()")
try("local t = setmetatable({}, {__metatable = 1}) setmetatable(t, {})")
try("return tostring(setmetatable({}, {__tostring = function() return 1 end}))")
try("x = = 1")
try("local x <const> = 1; x = 2")
try("goto nowhere")
try("for i = 1, 2 do local x ::l:: end goto l")
local T = setmetatable({}, {__tostring = function() return "T!" end})
local N = setmetatable({}, {__tostring = function() return 42 end})
print(string.format("[%s] [%5s] [%-4s|] [%.1s] %d", T, T, N, T, 7))
print(T, N, tostring(N))
print(pcall(string.format, "%s", setmetatable({}, {__tostring = function() return {} end})))
local parts = {"return ", "1 + ", "41", nil}
local i = 0
local f = load(function() i = i + 1 return parts[i] end)
print(f())
local once = false
print(type(load(function() if once then return nil end once = true return 5 end)))
print(type(load(function() return nil end)))
print(load("x =", "=named"))
local env = {y = 3}
print(load("return y", "c", "t", env)())
print(load("return 1", "c", "b"))
-- xpcall's handler runs where the error happened.
local function inner() error("deep") end
local function middle() inner() end
print(xpcall(middle, debug.traceback))
local obj = setmetatable({}, {__newindex = function() error("hi") end})
print(xpcall(function() obj.x = 1 end, debug.traceback))
print(xpcall(function() error("a") end, function(m) return "handled: " .. m end))
print(xpcall(function() error("a") end, function(m) error("again") end))
print(xpcall(function() return 1, 2 end, print))
print(pcall(xpcall, function() error("x") end, function(m) return m .. "!" end))
print(xpcall(function() local x = nil; return x.y end, function(m) return (m:gsub("^.-:%d+: ", "")) end))
-- Names of values read by other keys than constant strings (C Lua 5.4.7).
do
  local t, k = {key = nil, 5}, "key"
  print(pcall(function() return t[k].x end))
  print(pcall(function() return t[1].x end))
  print(pcall(function() return t[300].x end))
  print(pcall(function() return t[-1] + 1 end))
  print(pcall(function() return t[1.5]() end))
  print(pcall(function() return #t[2] end))
  print(pcall(function() return t[1] | 1.5 end))
  print(pcall(function() return t[k] .. "s" end))
  print(pcall(function() return t[string.rep("long key ", 6)].x end))
end
-- Arguments C Lua requires.
print(pcall(string.sub, "abc"))
print(pcall(setmetatable, {}))
print(pcall(rawlen))
print(pcall(xpcall, print))
print(pcall(xpcall, print, 1))
print(pcall(load))
print(pcall(load, true))
print(load(5))
print(pcall(table.unpack))
print(pcall(table.unpack, 5))
-- Repeated labels, reported where C Lua reports them.
print(load("::a:: ::a:: return x ..."))
print(load("::a:: ; ::b:: ::a::"))
print(load("::a:: local function f() ::a:: end ::b:: ::b::"))
print(load("::a::\n::b::\n;\n::a:: x = = 1"))
print(load("repeat ::r:: until x ::r:: ::r::"))
-- Values read from a variable named _ENV are globals in error messages.
print(pcall(function() return _ENV.nothing.y end))
print(pcall(function() local k = "nothing" return _ENV[k].y end))
print(pcall(function() return _ENV[1].y end))
print(pcall(function() local _ENV = {} return _ENV.a.b end))
print(pcall(function() local _ENV = {} local k = 2 return _ENV[k]() end))
print(pcall(function() return _ENV.undefined_function() end))
-- Metamethod loops, __tostring and __name, error levels, failing handlers.
local loop = setmetatable({}, {}) getmetatable(loop).__index = loop getmetatable(loop).__newindex = loop
print(pcall(function() return loop.x end))
print(pcall(function() loop.x = 1 end))
print(pcall(tostring, setmetatable({}, {__tostring = function() return 1 end})))
print(pcall(tostring, setmetatable({}, {__tostring = function() return {} end})))
local named = setmetatable({}, {__name = "MyType"})
print(pcall(string.rep, named), pcall(math.floor, named), pcall(function() return named + 1 end), pcall(function() return #named < 1 end))
print(pcall(function() return named < named end), pcall(function() return named .. "x" end))
print(tostring(named):match("^MyType: ") ~= nil, tostring(setmetatable({}, {__name = 42})):match("^table: ") ~= nil)
local function lvl(n) error("at level " .. n, n) end
print(pcall(lvl, 1)) print(pcall(lvl, 2)) print(pcall(lvl, 0)) print(pcall(lvl, 3))
print(xpcall(function() error("e") end, function(m) error("again") end))
print(xpcall(function() error("e") end, function(m) return m:upper() end))
print(select("#", xpcall(function() error() end, function(m) return m, 2, 3 end)))
print(pcall(error)) print(pcall(error, nil)) print(pcall(error, setmetatable({}, {__tostring = function() return "custom" end})))
print(pcall(setmetatable, setmetatable({}, {__metatable = "locked"}), {}))
print(getmetatable(setmetatable({}, {__metatable = "locked"})), getmetatable("x").__index == string)
print(pcall(rawset, {}, nil, 1), pcall(rawset, {}, 0/0, 1), pcall(next, {}, {}))
-- Lexer and parser errors: strings, escapes, long brackets, stray characters, attribs.
local cases = {
  "x = 'abc", "x = 'ab\ncd'", "x = \"a\\qb\"", "x = '\\x4g'", "x = '\\x'", "x = '\\u{}'", "x = '\\u{110000000}'",
  "x = '\\u{7FFFFFFF}'", "x = '\\u{80000000}'", "x = '\\u{41'", "x = '\\u41'", "x = '\\999'", "x = '\\256'", "x = '\\255'",
  "x = [[abc", "x = [==[abc]=]", "--[[ unfinished", "--[==[ x ]=]", "x = [=a", "x = [==", "x = '\\z\n\n'",
  "x = 'a\\\nb'", "x = '\\r\\n'", "x = 3 ~= 4 ~ 5", "x = a.b.c:d", "x = #", "x = @", "x = $", "x = `", "x = !",
  "x = 'tab\there'", "x = \"\\65\\066\\0677\"", "goto", "::a", "local function", "x = function() end end",
  "return return", "x = {1, 2,, 3}", "x = (", "f(", "a.b = ", "local a <unknown> = 1", "local a <const> = 1 a = 2",
}
for _, src in ipairs(cases) do
  local f, err = load(src, "=s")
  print(f and "ok" or err)
end
-- goto and break errors: reported when the function closes, first one first, at the token after 'end'.
for _, s in ipairs{
  "break --c\n ", "goto x\n\n\n", "local f = function()\n goto y\nend\n\nx = 1", "local f = function()\n break\nend\n\n\nx = 1",
  "goto a\nbreak", "break\ngoto a", "do break end\n\n", "while true do end break\n", "x = function() goto q end y = 1",
  "if x then\n  break\nend", "repeat local x until x break", "local function f()\n\n  break\nend --[[\n\n]] return f",
  "goto a; local x; ::a:: print(x)", "do goto a; local x end ::a::",
} do
  print((select(2, load(s, "=s"))))
end
-- Metamethod corners: __index/__newindex loops, __call chains, comparison results, __close errors.
local function try(f, ...) local r = table.pack(pcall(f, ...)) for i = 1, r.n do r[i] = tostring(r[i]) end return table.concat(r, " ", 1, r.n) end
local loop = setmetatable({}, {}) getmetatable(loop).__index = loop
print(try(function() return loop.x end))
local nl = setmetatable({}, {}) getmetatable(nl).__newindex = nl
print(try(function() nl.x = 1 end))
local deep = {} for i = 1, 150 do deep = setmetatable({}, {__index = deep}) end
print(try(function() return deep.x end))
local c = setmetatable({}, {__call = 1}) print(try(c))
local cc = setmetatable({}, {__call = setmetatable({}, {__call = function(...) return select("#", ...) end})}) print(try(cc, 1))
local v = setmetatable({}, {__concat = function(a, b) return "C" end}) print(v .. 1, 1 .. v, "a" .. v .. "b", try(function() return {} .. v end))
local e1 = setmetatable({}, {__eq = function() return 1 end}) local e2 = setmetatable({}, getmetatable(e1)) print(e1 == e2, e1 ~= e2, e1 == {}, rawequal(e1, e2))
local u = setmetatable({}, {__unm = function() return "neg" end, __bnot = function() return "bnot" end, __len = function() return nil end}) print(-u, ~u, #u)
print(try(function() return #setmetatable({}, {__len = function() error("L") end}) end))
local lt = setmetatable({}, {__lt = function(a, b) return "yes" end, __le = function() return nil end}) print(lt < lt, lt <= lt, lt > 1, 1 >= lt)
print(try(function() return {} < {} end), try(function() return 1 < "2" end), try(function() return "a" < 1 end), try(function() return {} <= 1 end))
print(try(function() local t = setmetatable({}, {__index = function(t, k) return k * 2 end}) return t[21], t.x end))
print(try(function() return ("x"):bad() end), try(function() local s = "x" return type(s.len) end), ("abc"):len(), #"abc")
local mt = {__index = string} print(getmetatable("").__index == string, try(setmetatable, "x", {}), try(getmetatable, nil))
print(try(function() return type(setmetatable({}, {__metatable = "locked"})) end), getmetatable(setmetatable({}, {__metatable = false})))
print(try(setmetatable, setmetatable({}, {__metatable = 1}), {}))
print(try(function() local t <close> = setmetatable({}, {__close = function(o, e) error("in close") end}) error("body") end))
print(try(function() local t <close> = 42 end), try(function() local t <close> = nil local u <close> = false return "ok" end))
print(try(function() return math.huge // 0, 5 % math.huge, -5 % math.huge, 5 % -math.huge, 0.0 % 1 end))
-- Error lines across lines: a call is at its '(' (or string, or table), a link of a chain where it ended, a 'for' at 'do' and after 'in', as C Lua.
local function line_of(src)
  local ok, msg = pcall(load(src, "=s"))
  return (tostring(msg):gsub("\n.*", ""))
end
for _, src in ipairs{
  "for i = 1, 'a'\n do end", "for i = 1,\n 'a'\n\n do end", "for i = {}, 2 do end", "for i = 1, 2, 0\n\ndo end",
  "for k in next, {}, nil, 42\n do end", "for k in next, {}, nil,\n 42\n\n do end", "for k, v\n in\n\n 3 do end",
  "for k, v in\n\n 3,\n 4\n do end", "for k in pairs({1}) do error('x', 2) end",
  "a\n(\n23)\n", "local a = {x = 13}\na\n.\nx\n(\n23\n)", "local t = {} t\n:\nm\n(\n)", "local t = {} t:m\n'x'", "local t = {} t:m\n{}",
  "f\n'x'", "f\n{\n}", "local function g() error('up', 2) end\ng\n(\n)", "local f = print\nf(\n1)(\n2)",
  "local s = ('x'):rep(2)\n:bad\n()", "x = nil\n x\n .y\n .z = 1", "return (nil)\n(1)",
} do
  print(line_of(src))
end
local function line_of(src)
  local ok, msg = pcall(load(src, "=s"))
  return (tostring(msg):gsub("\n.*", ""))
end
for _, src in ipairs{
  "local t\nt\n:\nm()", "local t = {}\nlocal v = t.a\n+ 1",
  "local t = {}\nlocal v = t\n.a\n.b\n+ 1", "local t = {}\nt\n.a\n.b\n.c = 1", "local t = {}\nlocal x = #t\n.a",
  "local t = {}\nt:m(\n1,\n2\n)",
  "local s = 'x'\nreturn s\n:upper()\n:lower()\n:nope()", "local a = {}\nreturn a.b\n.c\n(1)", "return 1\n+\n{}", "return {}\n..\n'x'", "return -\n{}", "return #\n5", 
  "for i = 1,\n 2, 0 do end", "for i = 1, 2 do\n local t = nil\n t.x = i\nend",
  "for k, v in pairs({1})\ndo\n v.x = 1\nend", "local t = {}\ntable.insert(\nt,\n1,\n2,\n3)",
} do
  print(line_of(src))
end
-- Lines across lines, continued: the last link of a chain where it ends, a statement's stores and <close> check at its last token, <const> checks at the token after the target (or after a function's end).
local function line_of(src)
  local ok, msg = pcall(load(src, "=s"))
  return (tostring(msg):gsub("\n.*", ""))
end
for _, src in ipairs{
  "local config = {}\nlocal v = config\n.server\n.port", "local t = {}\nreturn t\n[1]\n[2]", "local t = {}\nreturn t[\n1\n]\n.x",
  "local t = {}\nt.a\n.b = 1", "local f = function() end\nf()\n.x = 1", "local f = function() end\nreturn f()\n.x",
  "return ('x')\n:rep(2)\n.y.z", "local t = setmetatable({}, {__index = function(t, k) error('idx ' .. k, 2) end})\nreturn t\n.a",
  "local x <close> =\n 1", "local x <close>, y =\n 1,\n 2", "local t = nil\nt.x,\n t.y =\n 1,\n 2",
  "local a = {}\na.b.c\n= 1", "local a\na\n.b = 1", "x = nil\nx.y\n.z\n.w = 1", "local t = {}\nlocal v = t.a\n.b",
  "local s = nil\nreturn #s\n.x",
} do
  print(line_of(src))
end
for _, src in ipairs{"local x <const> = 1\nx\n=\n2", "local x <const> = 1\nx = \n2", "local x <const> = 1\nlocal y\ny, x =\n1, 2"} do
  print(select(2, load(src, "=s")))
end
for _, src in ipairs{"local x <const> = 1\nfunction x()\nend\n\nreturn", "local x <const> = 1\nfunction x() end", "local t <const> = {}\nfunction t.f()\nend", "local x <const> = 1\nfunction x() goto nope end"} do print(select(2, load(src, "=s"))) end
-- A left operand is loaded at its operator's line.
print(select(2, pcall(load("local t\nlocal v = t\n.a\n+ 1", "=s"))))
print(select(2, pcall(load("local t = {}\nlocal v = t\n.a\n..\n\"x\"", "=s"))))
print(select(2, pcall(load("local t = {}\nlocal v = t\n.a\n<\n1", "=s"))))
print(select(2, pcall(load("local t\nlocal v = t\n.a\nand 1", "=s"))))
-- Comparisons are at their right operand's line.
for _, src in ipairs{"local t = {}\nlocal v = t\n.a\n<\n1", "local t = {}\nif t\n.a\n<\n1 then end", "local t = {}\nlocal v = 1\n<\nt", "local t = {}\nwhile t.a\n<=\n2 do end", "local t = {}\nlocal v = t.a\n>\nt.b", "local t = {}\nreturn t\n<\n{}\n", "local a = {}\nlocal v = a == 1 or a\n<\n\n2"} do print(select(2, pcall(load(src, "=s")))) end
-- Parameter lists: "<name> or '...' expected", as C Lua.
for _, s in ipairs{"function f(1) end", "function f(a,) end", "function f(a, 2", "local f = function(", "function f(...,a) end", "function f(a b) end", "function t:m(,) end"} do print(select(2, load(s, "=s"))) end
-- How errors name constants, strings in arithmetic, and values from every source (probed, all as C Lua).
for _, s in ipairs{
  "return 'abc' + 1", "return 1 + 'abc'", "return -'abc'", "return #5", "return ('x').y.z", "return ('x')()",
  "local t = {} return t.x.y", "return nil .. 'x'", "return 'x' < 1", "return {} .. 'x'", "local a = 'abc' return a + 1",
  "return math.pi.x", "return ('abc'):nope()", "return 1 & 1.5", "return 'a' | 1", "return '1.5' // 0 & 1",
  "local t = {x = 'abc'} return t.x + 1", "return true + 1", "local up = 'u' return (function() return up + 1 end)()",
  "return 2^63 | 0", "return '10' + {}", "return ({}).x.y", "x = 'g' return x + 1", "return _ENV.nope.y",
} do
  print((select(2, pcall(load(s, "=s")))))
end
-- Too many locals: found by the parser where C Lua finds it (near the token, before later syntax errors), at every kind of declaration.
local s = "\nfunction foo ()\n  local "
for j = 1,300 do s = s.."a"..j..", " end
s = s.."b\n"
print(select(2, load(s)))
local s2 = "local a1" for j = 2, 250 do s2 = s2 .. ", a" .. j end print(select(2, load(s2)))
local s3 = "\n\nlocal a1\n" for j = 2, 210 do s3 = s3 .. "local a" .. j .. "\n" end print(select(2, load(s3)))
local function names(prefix, n, sep) local t = {} for i = 1, n do t[i] = prefix .. i end return table.concat(t, sep or ", ") end
for _, src in ipairs{
  "function f(" .. names("p", 200) .. ") end", "function f(" .. names("p", 201) .. ") end",
  "local t = {} function t:m(" .. names("p", 199) .. ") end", "local t = {} function t:m(" .. names("p", 200) .. ") end",
  "local " .. names("a", 196) .. " for i = 1, 2 do end", "local " .. names("a", 197) .. " for i = 1, 2 do end",
  "local " .. names("a", 195) .. " for k, v in pairs({}) do end", "local " .. names("a", 196) .. " for k in pairs({}) do end",
  "local " .. names("a", 198) .. " for k, v, w in pairs({}) do end", "local " .. names("a", 199) .. " local function f() end",
  "local " .. names("a", 200) .. " local function f() end", "do local " .. names("a", 200) .. " end local " .. names("b", 200),
  "local " .. names("a", 150) .. " do local " .. names("b", 50) .. " end local " .. names("c", 50),
  "local " .. names("a", 150) .. " do local " .. names("b", 51) .. " end",
  "repeat local " .. names("a", 201) .. " until true", "local x = function() local " .. names("a", 201) .. " end",
  "local " .. names("a", 200) .. "\nlocal x = function(\n" .. names("p", 200, ",\n") .. ") end",
  "local " .. names("a", 201, " <const>, ") .. " <const> = 1",
} do
  print((select(2, load(src, "=s"))))
end

-- math.fmod with one bad argument. With both bad, C Lua's own message
-- depends on the C compiler, which checks its two arguments in either
-- order (scripts/gendiff.sh); with one, every build names that one.
for _, args in ipairs{{"x", 1}, {1, "y"}, {1.5}, {"x", 2.5}, {2.5, {}}, {nil, 1}, {7, nil}} do
  print(pcall(math.fmod, args[1], args[2]))
end

-- A library function's error after a callback returned: still the place of
-- the call, when Lua code made it, and the name it used.
do
  local bad, good = setmetatable({}, {__tostring = function() return {} end}), setmetatable({}, {__tostring = function() return "x" end})
  local s = string
  for _, f in ipairs{
    function() return tostring(bad) end, function() print(bad) end, function() print(good, 1, good) end,
    function() return string.format("%s", bad) end, function() return string.format("%s %s", good, bad) end,
    function() return string.format("%s %d", good, "y") end, function() return s.format("%s %d", good, {}) end,
    function() return ("%s %d"):format(good, {}) end, function() return ("%s %d"):format(good) end, function() return string.format("%s %y", good) end,
    function() return string.gsub("abc", "%w", function() return {} end) end, function() return string.gsub("abc", "%w", table.pack) end,
    function() return ("abc"):gsub("%w", setmetatable({}, {__index = function() return {} end})) end,
    function() return load(function() return {} end) end,
  } do
    print(pcall(f))
  end
  print(pcall(tostring, bad)) print(pcall(string.format, "%s %d", good, {})) print(pcall(string.gsub, "abc", "%w", table.pack)) print(pcall(load, function() return {} end))
end
-- `ipairs` and `gsub` through `__index`: an access that fails there has no place, and a chain without an end stops.
do
  local loop = {} setmetatable(loop, {__index = loop})
  local deep = setmetatable({}, {__index = setmetatable({}, {__index = 5})})
  for _, t in ipairs{setmetatable({}, {__index = 5}), loop, deep} do
    print(pcall(function() for _ in ipairs(t) do end end)) print(pcall(ipairs(t), t, 0))
    print(pcall(function() return (string.gsub("abc", "%w", t)) end)) print(pcall(string.gsub, "abc", "%w", t))
  end
  print(pcall(function() for _ in ipairs(5) do end end)) print(pcall(function() for _ in ipairs() do end end))
  local chain = setmetatable({}, {__index = setmetatable({"one"}, {__index = function(_, k) if k < 4 then return "f" .. k end end})})
  for i, v in ipairs(chain) do print(i, v) end
  print((string.gsub("1 2 a", "%w", setmetatable({}, {__index = function(_, k) return k == "a" and "A" or false end}))))
end
