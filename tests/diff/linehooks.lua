-- Line hooks report lines as C Lua does where a constant decides a jump:
-- after a loop left by `break`, a condition that always jumps (`if true
-- then break`, `if false then`, `while false do`, `until false`); a
-- constant alone on its line in `and`/`or`; a `local` after a condition
-- that never jumps; the condition of a `repeat` that closes a variable.
-- Where the statements run the same instructions as C Lua's, a count hook
-- sees them too.

local function trace(name, src)
  local f = assert(load(src, "=" .. name))
  local t = {}
  debug.sethook(function(_, l) t[#t + 1] = l end, "l")
  f()
  debug.sethook()
  print(name, table.concat(t, " "))
end

-- The line of each instruction run, from a count hook.
local function steps(name, src)
  local f = assert(load(src, "=" .. name))
  local t = {}
  debug.sethook(function() t[#t + 1] = debug.getinfo(2, "l").currentline end, "", 1)
  f()
  debug.sethook()
  print(name, "steps", table.concat(t, " "))
end

local obj = "local function obj() return setmetatable({}, {__close = function() end}) end\n"

-- `if true then break` after an inner loop left by `break`.
trace("for", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\ntrue then\nbreak\nend\nend")
-- The `if` on the inner loop's last line.
trace("same line", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end if\ntrue then\nbreak\nend\nend")
-- A `while` inside.
trace("while", "for j = 1, 2 do\nwhile true do\nbreak end if\ntrue then\nbreak\nend\nend")
-- A `repeat` inside, and a `while` outside.
trace("repeat", "local n = 0\nwhile n < 2 do\nn = n + 1\nrepeat\nbreak\nuntil false\nif\ntrue then\nbreak\nend\nend")
-- A variable to close in the outer loop.
trace("close", obj .. "for j = 1, 2 do\nlocal c <close> = obj()\nfor i = 1, 2 do\nbreak end if\ntrue then\nbreak\nend\nend")
-- A statement that is no jump after the loop.
trace("local", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end local x = 1\nend")
-- An inner loop that ends without `break`.
trace("no break", "for j = 1, 2 do\nfor i = 1, 2 do\nlocal z = 1 end if\ntrue then\nbreak\nend\nend")
-- A `goto` out of the inner loop, to a label before the `if`.
trace("goto", "for j = 1, 2 do\nfor i = 1, 2 do\ngoto out end\n::out::\nif\ntrue then\nbreak\nend\nend")
-- An `if` with a test after the loop, and `break` in its arm.
trace("test", "local x = true\nfor j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\nx then\nbreak\nend\nend")
-- Other constants that always break.
trace("number", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\n1 then\nbreak\nend\nend")
trace("string", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\n'x' then\nbreak\nend\nend")
trace("not nil", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\nnot nil then\nbreak\nend\nend")
-- Constants that always skip a block, after a loop left by `break`.
trace("if false", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\nfalse then\nx = 1\nend\nend")
trace("if nil", "for j = 1, 2 do\nfor i = 1, 2 do\nbreak end\nif\nnil then\nx = 1\nend\nend")
trace("while false", "for i = 1, 2 do\nbreak end\nwhile\nfalse do\nend\nlocal y = 1")
trace("until false", "local n = 0\nfor i = 1, 2 do\nbreak end\nrepeat\nn = n + 1\nif n == 2 then break end\nuntil\nfalse\nlocal y = 1")

-- A constant that decides `and`/`or`, alone on its line, in a value, a
-- condition, a table and a return; and one that does not decide.
for _, c in ipairs({"nil\nand", "false\nand", "1\nor", "'x'\nor", "true\nor", "1\nand", "nil\nor"}) do
  local name = c:gsub("\n", " ")
  trace(name, "local x = 5\nlocal y =\n" .. c .. "\nx\nreturn y")
  trace(name .. " if", "local x = 5\nif\n" .. c .. "\nx\nthen\nx = 1\nend")
  trace(name .. " table", "local x = 5\nlocal t = {\n" .. c .. "\nx\n}\nreturn t")
  trace(name .. " return", "local x = 5\nreturn\n" .. c .. "\nx")
  steps(name, "local x = 5\nlocal y =\n" .. c .. "\nx\nreturn y")
end
-- A `nil` after a constant that does not decide, or after a condition
-- that never jumps, is loaded on its own line.
steps("nil after", "local a local b = true and nil")
trace("nil after if", "local a\nif true then\nlocal b\nend")
trace("nil after and", "local a\nlocal b =\n1 and\nnil")

-- Constants among other operands.
for _, c in ipairs({"x and nil or 2", "(x and 1) or nil", "x or false", "nil or 1 or x", "(1 or x) and nil"}) do
  trace(c, "local x\nfor i = 1, 2 do\nif\n" .. c .. " then\ngoto out\nend\nend\n::out::")
  trace(c .. " value", "local x = 5\nlocal y =\n" .. c:gsub(" ", "\n") .. "\nreturn y")
end

-- `repeat` with a variable to close or a captured one: the constant
-- conditions, and others.
for _, c in ipairs({"true", "1", "false", "nil", "not nil", "n == 3", "x", "n > 5 or x"}) do
  steps("close " .. c, "local x, n = nil, 0\nrepeat\nlocal c <close> = nil\nn = n + 1\nif n == 2 then break end\nuntil\n" .. c)
  steps("upvalue " .. c, "local x, n = nil, 0\nrepeat\nlocal k = n\nlocal f = function() return k end\nn = n + 1\nif n == 2 then break end\nuntil\n" .. c)
  trace("close " .. c, "local x, n = nil, 0\nrepeat\nlocal c <close> = nil\nn = n + 1\nif n == 2 then break end\nuntil\n" .. c)
end
