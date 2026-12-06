-- Compared with C Lua by ./run diff: printed values must be identical.
print(1, 1.0, -0.0, 1e15, 1e100, 2^53, 2^63, -2^63, 1/0, -1/0, 0.1, 1/3)
print(math.maxinteger, math.mininteger, math.maxinteger + 1, 7 // 2, -7 // 2, 7 % -3, -7.5 % 2)
print(3 | 5, 3 ~ 5, ~0, 1 << 62, 1 << 63, 1 << 64, -1 >> 63)
print("10" + 1, "3" * "4", 10 / 2, 2^-1074, 5e-324, 123456789012345678)
print(string.format("%5.1f|%-5d|%05d|%x|%X|%o|%e|%g|%g|%a", 3.14159, 42, -42, 255, 255, 8, 1234.5, 1e20, 1e-5, 1))
print(string.format("%q", "tab\there\0zero\r\n\"q\"\\"), string.format("%q", 2^63), string.format("%q", math.mininteger))
print(tostring(nil), tostring(true), select("#", nil, nil), select(-1, 1, 2, 3))
print(#"abc", ("x"):rep(3, "-"), ("hello"):sub(-3, -2), ("hello"):byte(1, -1))
print(pcall(error, "e"), pcall(error, nil), pcall(error))
print(tonumber("0x10"), tonumber("1e2"), tonumber(" 5 "), tonumber("z", 36), tonumber("1e"), tonumber(""))
for i = 3, 1, -1 do io.write(i, " ") end print()
for i = 1, 2, 0.5 do io.write(i, " ") end print()
local t = setmetatable({}, {__index = function(_, k) return k * 2 end})
print(t[21], rawget(t, 21), #{1, 2, 3, nil, 5} >= 3)
print(math.floor(-3.5), math.ceil(-3.5), math.abs(math.mininteger), math.fmod(-7, 3), math.modf(-3.7))
print(math.max(1, 2.5, 2), math.min(3, 1.0, 2), math.tointeger(3.0), math.type(1), math.type(1.0), math.type("1"))
for _, f in ipairs{"%10.1000s", "%#d", "%+s", "%010s", "%-#5x", "% u", "%#u", "%+c", "%.3c", "%00d", "%5.2f", "%-+8.3e", "%#o", "%F", "%t", "%1.100d", "%" .. string.rep("1", 30) .. "d", "%5q", "%-5c"} do
  print(f, pcall(string.format, f, 65))
end
print(pcall(string.format, "%10s", "a\0b"), select(2, pcall(string.format, "%s", "a\0b")) == "a\0b")
-- A constant operand that lets the other side decide still gives one value.
local function three() return 1, 2, 3 end
local a3, b3 = 3 and three()
print(a3, b3, select("#", 3 and three()), select("#", nil or three()), #{true and three()})
print((function(...) return "x" and ... end)(4, 5, 6))
print((function() return false or three() end)())
-- One object for equal long string literals in a chunk, as in C Lua.
local long1 = "a string that is long enough not to be interned by the lexer"
local function long2() return "a string that is long enough not to be interned by the lexer" end
print(string.format("%p", long1) == string.format("%p", long2()))
-- Tail calls.
local function tloop(n) if n == 0 then return "done" end return tloop(n - 1) end
print(tloop(1000000))
local function even(n) if n == 0 then return true end return odd(n - 1) end
function odd(n) if n == 0 then return false end return even(n - 1) end
print(even(100001), odd(100001))
local function three(a, b, c) return a, b, c end
print((function() return three(1) end)())
print((function() return three(1, 2, 3, 4, 5) end)())
local function va(...) return select("#", ...), ... end
print((function() return va(1, nil, 3) end)())
local function captured() local x = 1 local function get() return x end return (function(...) return ... end)(get) end
print(captured()())
print((function() return select("#", 1, 2) end)())
local callable = setmetatable({}, {__call = function(_, a) return a * 2 end})
print((function(a) return callable(a) end)(21))
print(pcall(function() return error("tail error") end))
local obj = {v = 5}
function obj:get() return self.v end
print((function() return obj:get() end)())
local one = (function() return three(7, 8, 9) end)()
print(one)
local function deep(n, ...) if n == 0 then return select("#", ...) end return deep(n - 1, n, ...) end
print(deep(100))
-- Float loops with NaN: C Lua skips only when the limit is passed already.
for _, a in ipairs{{0/0, 1, 1}, {1, 0/0, 1}, {1, 2, 0/0}, {0/0, 0/0, -1}, {2, 1, 0/0}} do
  local n = 0 for i = a[1], a[2], a[3] do n = n + 1 if n > 3 then break end end io.write(n, " ")
end
print()
local nan, inf = 0/0, 1/0
for _, f in ipairs{"%f", "%.3f", "%g", "%e", "%a", "%A", "%5.1f", "%+f", "% f", "%05f", "%-6f|", "%+08.2e", "%G", "%E", "%10a"} do
  print(f, string.format(f, nan), string.format(f, -nan), string.format(f, inf), string.format(f, -inf), string.format(f, -0.0))
end
-- Returns of everything up to the top: 'return f()' and 'return ...'.
local function many() return 1, nil, 3, nil end
local function pass_on(...) return ... end
local function via_call() return many() end
local function via_native() return select(2, "a", "b", "c") end
print(select("#", pass_on()), select("#", pass_on(nil, nil)), via_call())
print(via_native(), (via_native()), select("#", via_call()))
local t = {via_call()} print(#t, t[3])
-- Constants folded as C Lua folds them (bitwise on integral floats, float // and %, no division by zero), and what flows from them through and/or.
print(3.0 // 2, 7.5 % 2, -7.5 % 2, 7 // 2.0, -7 // 2.0, 5.5 % -2, 1e308 // 1e-308, 3 % math.huge, -3 % math.huge)
print(1 << 63, 1 << 64, 1 >> -1, -1 >> 1, 2^53 & 3, 3.0 | 4, 7.0 ~ 2, 1.0 << 2.0, ~0.0, ~-1.0, ~2^53)
print(pcall(function() return 1.5 & 1 end), pcall(function() return ~1.5 end), pcall(function() return 1 // 0 end))
print(1 / 0, -1 / 0, 0 / 0 ~= 0 / 0, 1 // 0.0, -1 // 0.0, 1 % 0.0 ~= 1 % 0.0, math.mininteger // -1, math.mininteger % -1)
print(pcall(function() return ~((~0.0) and "abc") end))
print(pcall(function() return ~((7 // 2.0) and "abc") end), pcall(function() return -((1.0 << 1) and "abc") end))
-- Numbers to text and back, as C Lua's printf and strtod give them.
for _, v in ipairs{1e15, 1e16, 1e100, -0.0, 2^63, -2^63, math.pi, 1/3, 0.1, 100.0, 1e-5, 123456789012345.0, 2^53, 5e-324, 1.7976931348623157e308, 3.0, -1.5e-7} do
  io.write(tostring(v), " ", v .. "", " ", string.format("%s", v), " | ")
end
print()
for _, s in ipairs{"0x1p4", "0x.8", "1e+", "1e+2", ".5", "5.", "  0x10  ", "0x", "1 2", "inf", "-inf", "nan", "0x7fffffffffffffff", "0xffffffffffffffff", "9223372036854775808", "-9223372036854775809", "1e400", "-1e400", "0x1P-1074", "\t12\n", "12a", "", "-", "+5", "+-5", "0b101"} do
  io.write(tostring(tonumber(s)), " ")
end
print()
for _, a in ipairs{{"ff", 16}, {"FF", 16}, {"zz", 36}, {"10", 2}, {"12", 2}, {" 11 ", 2}, {"-7", 8}, {"7fffffffffffffff", 16}, {"8000000000000000", 16}, {"1.5", 10}, {"", 10}, {"-", 10}} do
  io.write(tostring(tonumber(a[1], a[2])), " ")
end
print()
print(pcall(tonumber, "10", 1), pcall(tonumber, "10", 37), pcall(tonumber, 10, 16), pcall(tonumber))
print(math.tointeger("8"), math.tointeger(8.0), math.tointeger("x"), math.tointeger(2^63), 10 // 3, 10.0 // 3, -10 // 3, 10 % -3, -10 % 3, 5.3 % 2, 2^-1074)
print(string.format("%.14g", 0.1), string.format("%5.2s", "abc"), string.format("%q", 0/0), string.format("%q", -0.0), string.format("%q", 1e100))
-- %q round trips through load, every byte and number kind (probed against C Lua).
local all = {} for i = 0, 255 do all[#all + 1] = string.char(i) end
local vals = {0, -0.0, 1, -1, math.maxinteger, math.mininteger, 1/0, -1/0, 0.1, 1e300, 5e-324, 2^53, 1/3, "", "a\0b", "\r\n\t\"\\", table.concat(all), "\xff\xfe", "x\n", "1e2", 255, 1.5}
for _, v in ipairs(vals) do
  local q = string.format("%q", v)
  local back = load("return " .. q)()
  local same = back == v or (v ~= v and back ~= back)
  io.write(#q, ":", tostring(same), ":", math.type(back) or type(back), " ")
end
print()
print(string.format("%q", 0/0), string.format("%q", math.mininteger), string.format("%q", 2^63), string.format("%q", -0.0), string.format("%q", 1e100))
print(pcall(string.format, "%q", {}), pcall(string.format, "%q", print), string.format("%q", true), string.format("%q", nil))
-- Number literals in source: overflow to float, wrapping hex, hex floats, malformed ones.
print(9223372036854775807, 9223372036854775808, -9223372036854775808, math.type(9223372036854775808))
print(0xffffffffffffffff, 0x1ffffffffffffffff, 0x7fffffffffffffff, 0x8000000000000000, 0xffffffffffffffffff)
print(1e400, -1e400, 1e-400, 0x1p-1074, 0x1p1024, 0x.1p4, 0xA.8p0, load("return 0x.p1") == nil)
print(3., .5, 3e0, 3E+2, 0x10P-2, 0X1F, 00010, 1e00)
print(math.type(3.), math.type(0x10), math.type(1e2), math.type(0x1p4))
print(2^63 == 9223372036854775808, math.maxinteger + 1 == math.mininteger, -0x8000000000000000)
for _, s in ipairs{"return 0x", "return 1e", "return 1..2", "return 0x1p", "return 1.2.3", "return 0b1", "return 08", "return 1_000"} do
  print(s, select(2, load(s)))
end
print(load("return 0xep1")(), load("return 0x.8")(), load("return 0xA")(), load("return 1e+1")())
-- math edge cases: integer/float results, fmod, modf, log bases, ult, floor division (probed against C Lua).
local function s(...) local t = {} for i = 1, select("#", ...) do local v = select(i, ...) t[i] = (math.type(v) or type(v)) .. ":" .. tostring(v) end return table.concat(t, " ") end
print(s(math.floor(2^70), math.floor(-2^63), math.floor(2^63), math.ceil(-0.5), math.floor(-0.0), math.ceil(2^53 + 0.5)))
print(s(math.fmod(7, 3), math.fmod(-7, 3), math.fmod(7, -3), math.fmod(math.mininteger, -1), math.fmod(7.5, 2), math.fmod(1, 0.0)))
print(pcall(math.fmod, 1, 0), pcall(math.fmod, 1.0, 0))
print(s(math.abs(math.mininteger), math.abs(-0.0), math.abs(-3), math.max(1, 2.0), math.max(2.0, 1), math.min(3, 3.0), math.max(-0.0, 0.0)))
print(s(math.tointeger(3.0), math.tointeger(3.5), math.tointeger("8"), math.tointeger("8.0"), math.tointeger({}), math.tointeger(2^63)))
print(s(math.modf(3.7), math.modf(-3.7), math.modf(5), math.modf(1/0), math.modf(-1/0), math.modf(0/0)))
print(s(math.sqrt(-1) ~= math.sqrt(-1), math.log(8, 2), math.log(100, 10), math.log(27, 3), math.log(0), math.exp(0)))
print(s(math.ult(1, -1), math.ult(-1, 1), 3 // 0.0, -3 // 0.0, 0/0 ~= 0/0, 3 % -0.0 ~= 3 % -0.0))
print(s(math.huge // 1, -math.huge // 1, math.huge % 2 ~= math.huge % 2, 5 // -2, -5 // 2, 5.0 // -2, -5 % 2, 5 % -2.0))
print(pcall(function() return 1 // 0 end), pcall(function() return 1 % 0 end), math.mininteger // -1, math.mininteger % -1)
-- string.format: a grid of specifiers, flags, widths and precisions against values of every kind.
local fmts = {"%5d", "%-5d", "%05d", "%+d", "% d", "%.3d", "%5.3d", "%x", "%#x", "%X", "%o", "%#o", "%c", "%5s", "%-5s", "%.2s",
  "%10.4f", "%-10.2e", "%+g", "%#g", "%.0f", "%.20g", "%a", "%.3a", "%5c", "%i"}
local vals = {0, -1, 255, 1.5, -0.0, 1e100, 2^63, math.mininteger, "abc", "12"}
for _, f in ipairs(fmts) do
  local row = {}
  for _, v in ipairs(vals) do
    local ok, r = pcall(string.format, f, v)
    row[#row + 1] = ok and ("[" .. r .. "]") or ("E:" .. r:gsub("^.-: ", ""))
  end
  print(f, table.concat(row, " "))
end
-- %q of every kind of value, number printing, tonumber with bases (probed against C Lua).
for _, v in ipairs{1, -1, 0, math.mininteger, math.maxinteger, 1.5, -0.0, 1/0, -1/0, 2^63, 0.1, 1e300, 5e-324, 123456789012345678} do
  print(string.format("%q", v))
end
print(string.format("%q", 0/0))
print(string.format("%q", "a\0b\1c\r\n\t\"\\\127\200\255z9\0009"))
print(string.format("%q", "\n"), string.format("%q", ""), string.format("%q", "\0001"))
for _, v in ipairs{true, false} do print(string.format("%q", v)) end
print(pcall(string.format, "%q", {}), pcall(string.format, "%q", print), pcall(string.format, "%10q", 1))
print(load("return " .. string.format("%q", math.mininteger))() == math.mininteger, load("return " .. string.format("%q", 0.1))() == 0.1)
print(string.format("%s|%s|%s", 1e15, 1e16, -1e15), 2^53, 2^53 + 1, 1e100, 123456.789e3, 0.1 + 0.2, 100 // 1.0, -0.0)
print(tostring(1/0), tostring(-1/0), math.tointeger("0x10"), tonumber("  0x1p4  "), tonumber("1e"), tonumber(""), tonumber("0x"), tonumber("1 2"))
print(tonumber("10", 2), tonumber("ff", 16), tonumber("zz", 36), tonumber("8", 8), pcall(tonumber, "1", 1), pcall(tonumber, 1, 10), tonumber("-ff", 16), tonumber(" +11 ", 2))
-- Numeric for at the integer range's edges, float steps, mixed and string limits (probed, all as C Lua).
local function run(a, b, c)
  local out, n = {}, 0
  local ok, e = pcall(function()
    if c == nil then for i = a, b do n = n + 1 if n <= 4 then out[#out + 1] = tostring(i) .. math.type(i):sub(1, 1) end if n > 10 then break end end
    else for i = a, b, c do n = n + 1 if n <= 4 then out[#out + 1] = tostring(i) .. math.type(i):sub(1, 1) end if n > 10 then break end end end
  end)
  print(ok and n or e, table.concat(out, " "))
end
local M, m = math.maxinteger, math.mininteger
run(M - 2, M) run(m, m + 2) run(M, M) run(m, m, -1) run(M - 1, M, 2) run(m + 1, m, -2)
run(1, 3, 0.5) run(3, 1, -1) run(1.0, 3) run(1, 3.5) run(1, 3.9999999) run(1, math.huge) run(1, -math.huge)
run(-math.huge, 0) run(1, 2^53) run(1, 2^63) run(M, 2^63) run(-1, -2^63, -1) run(0.1, 1, 0.3)
run(1, 0/0) run(0/0, 1) run(1, 3, 0) run(1, 3, 0.0) run("1", 3) run(1, "3") run(1, 3, "1")
run(M, M - 1, -1) run(1, 0) run(1, 1, -1) run(0, M, M) run(0, m, m) run(1, 10, M) run(-1, 3, m)
run(3, 1.5, -0.5) run(2^63, 2^63 + 1) run(-0.0, 0) run(1, 1.0e308, 1e308)

-- The bitwise operators on values known only when they run: integers take
-- the dispatch loop's own path, floats with an integer value, numeric
-- strings and the errors the general one, in each form (two registers, a
-- constant, a shift by a number, `~` alone).
local function bits(x, y)
  local r = {}
  for _, f in ipairs({
    function() return x & y end, function() return x | y end, function() return x ~ y end,
    function() return x << y end, function() return x >> y end, function() return ~x end,
    function() return x & 12 end, function() return x | 12 end, function() return x ~ 12 end,
    function() return x << 3 end, function() return x >> 3 end, function() return x << -3 end,
    function() return 12 & x end, function() return 1 << x end, function() return -1 >> x end,
  }) do
    local ok, v = pcall(f)
    r[#r + 1] = ok and (math.type(v) or type(v)) .. ":" .. tostring(v) or v:gsub("^.-:%d+: ", "")
  end
  print(table.concat(r, " "))
end
local B = setmetatable({}, { __band = function() return "band" end, __shl = function() return "shl" end,
  __bnot = function() return "bnot" end, __bor = function(a, b) return "bor" end })
for _, p in ipairs({ { 6, 3 }, { -1, 1 }, { M, 63 }, { m, 64 }, { 5, -2 }, { 7, m }, { 0, M },
  { 6.0, 3 }, { 6, 3.0 }, { "6", "3" }, { " 0x10 ", 2 }, { "6.0", 1 }, { 1.5, 2 }, { 2^63, 1 },
  { "x", 1 }, { 1, "1.5" }, { {}, 1 }, { 1, nil }, { true, 1 }, { 0/0, 1 }, { B, 1 }, { 1, B } }) do
  bits(p[1], p[2])
end
