-- Names of functions their caller did not name, compared with C Lua by
-- ./run diff: where they are found among the loaded modules, `_LOADED`
-- in the registry, as "module.field", with a leading "_G." left out;
-- raw, one level deep, keys that are strings; '?' when nowhere. Each
-- function has one name here: under two, C Lua's choice changes from run
-- to run.
local function msg(f, ...) return select(2, pcall(f, ...)) end
local L = debug.getregistry()._LOADED
print(package and L == package.loaded)
print(msg(string.rep)) print(msg(setmetatable)) print(msg(math.floor, "x"))

local R = string.rep
string.rep = nil
print("nowhere", msg(R))
L.mine = {f = R} print("a new module", msg(R)) L.mine = nil
L["a.b"] = {f = R} print("a dotted key", msg(R)) L["a.b"] = nil
L["_G.x"] = {f = R} print("a key after _G.", msg(R)) L["_G.x"] = nil
L._Gx = {f = R} print("_Gx", msg(R)) L._Gx = nil
L[""] = {f = R} print("an empty key", msg(R)) L[""] = nil
L["a\0b"] = {f = R} print("a key with a zero", msg(R)) L["a\0b"] = nil
L.m = {["x\0y"] = R} print("a field with a zero", msg(R))
L.m = {["two words"] = R} print("a field with a space", msg(R)) L.m = nil
L.direct = R print("in _LOADED itself", msg(R)) L.direct = nil
_G.g_only = R print("a global", msg(R)) _G.g_only = nil
L.deep = {inner = {f = R}} print("deeper", msg(R)) L.deep = nil
L.prox = setmetatable({}, {__index = {f = R}}) print("__index", msg(R)) L.prox = nil
L.pp = setmetatable({}, {__pairs = function () return next, {f = R} end}) print("__pairs", msg(R)) L.pp = nil
L[1] = {f = R} print("a module under a number", msg(R)) L[1] = nil
for _, k in ipairs{1, true, 1.5} do L.num = {[k] = R} print("a field under", k, msg(R)) end
L.num = nil
L.s, L.fn = "x", print print("other values", msg(math.floor, "x")) L.s, L.fn = nil, nil

-- Always `_LOADED` in the registry, read again each time; never followed
-- through a metatable.
L.mine = {f = R}
if package then package.loaded = {} end
print("package.loaded replaced", msg(R))
if package then package.loaded = L end
local reg = debug.getregistry()
reg._LOADED = {other = {g = R}} print("_LOADED replaced", msg(R))
reg._LOADED = nil print("_LOADED nil", msg(R), msg(setmetatable))
reg._LOADED = 5 print("_LOADED a number", msg(R))
reg._LOADED = setmetatable({}, {__index = {m = {f = R}}}) print("_LOADED with __index", msg(R))
reg._LOADED = L
L.mine = nil
local G = L._G L._G = nil print("without _G", msg(setmetatable)) L._G = G
string.rep = R

-- A name at the call comes first.
for _, src in ipairs{"return string.rep()", "local r = string.rep return r()", "local t = {string.rep} return t[1]()",
                     "return (string.rep)()", "return ('x'):rep({})", "local f = string.rep; return f()",
                     "return (string.rep or print)()", "for _ in string.rep do end"} do
  print(pcall(load(src, "=c")))
end

-- Tracebacks name C functions the same way, then by the caller's name.
local gsub = string.gsub
local function trace(f) print((gsub(select(2, xpcall(f, debug.traceback)), "\n[^\n]*xpcall.*", ""))) end
string.rep = nil L.mine = {f = R}
print(select(2, xpcall(R, debug.traceback)))
L.mine = nil string.rep = R
trace(function () for _ in utf8.codes("ab\xff") do end end)
local function it() error("i") end
trace(function () for _ in it do end end)
trace(function () local w = coroutine.wrap(function () error("w") end) w() end)
-- A C function moved, which calls Lua: named as its caller named it.
local g = string.gsub string.gsub = nil
trace(function () g("a", "a", function () error("g") end) end)
string.gsub = g
local ts = tostring _G.tostring = nil
local moved = select(2, xpcall(function () ts(setmetatable({}, {__tostring = function () error("t") end})) end, debug.traceback))
_G.tostring = ts
print((gsub(moved, "\n[^\n]*xpcall.*", "")))
local function third(s) return (s:match("^[^\n]*\n[^\n]*\n([^\n]*)")) end
local tb = debug.traceback
print(third(tb("x", 0)))
debug.traceback = nil
print(third(tb("x", 0)))
_G.gtb = tb print(third(gtb("x", 0))) _G.gtb = nil
local t = {f = tb} print(third(t.f("x", 0)))
print(third(select(2, pcall(tb, "x", 0))))
debug.traceback = tb
print(third(select(2, pcall(tb, "x", 0))))
