-- Names of operands in error messages after `and`, `or` and `not`,
-- compared with C Lua by ./run diff. A value that comes out of `and`/`or`
-- has no name, unless a constant on the left passes the expression on to
-- the right operand, which then keeps its own.
local function try(src) local f, e = load(src, "=names") if not f then print("syntax", e) return end print(pcall(f)) end

-- A string constant that decides an `or` is the value, without a name.
try("return ('x' or 1) >> 1")
try("return 1 >> ('y' or 2)")
try("return ('0x7f' or 1) >> '1 2'")
try("return ~('x' or 1)")
try("return ('x' or 'y') >> 1")
try("return ('x' or 1)()")
try("local s = 'x' return ('x' or 1)(s)")
try("return (('x' or 1) or 2) >> 1")
try("return ((nil or 'x') or 2) >> 1")
try("return (nil or 'x' or 1) >> 1")
try("return (1 and 'x' or 2) >> 1")
try("return ('x' and 'y' or 1) >> 1")
try("local K <const> = 'x' return (K or 1) >> 1")
try("local K <const> = 'x' return (K or 1)()")
try("('x' or 1).y = 1")
try("('x' or 1)[1] = 1")
try("local K <const> = 'x' (K or 1).y = 1")

-- A constant that passes the expression on leaves the right operand's name.
try("return (nil or 'x') >> 1")
try("return (false or 'x')()")
try("return ('x' and 'y') >> 1")
try("local t = true return ('x' and t) >> 1")
try("local l = {} return (1 and l) >> 1")
try("local l = {} return (nil or (nil or l)) >> 1")
try("local l = {} return (1 and nil or l) >> 1")
try("local K <const> = 'x' return (nil or K) >> 1")
try("(nil or 'x').y = 1")
try("local t = {} return (nil or t.x)()")
try("local t = {} return (nil or t.x).y")
try("local t = {} return (nil or t):nomethod()")
try("local u = {} return (function() return (true and u) >> 1 end)()")

-- Any other `and`/`or`, `not` and comparisons: no name.
try("local l = {} return (l or 1) >> 1")
try("local l return (l or 'x') >> 1")
try("local t, l = true, {} return (t and l) >> 1")
try("local f, l = false, {} return (f or l) >> 1")
try("local l = {} return (l and l) .. 'a'")
try("local t = {} return (t.x or nil).y")
try("local t = {} return (t.x or t.x)()")
try("local l = {} return (not l) >> 1")
try("local l = {} return (l == l)()")
