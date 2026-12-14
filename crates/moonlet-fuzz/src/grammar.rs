//! Lua programs from a grammar.
//!
//! `chaos` writes programs for the `run` target: control flow, closures,
//! metatables with every event, coroutines, to-be-closed variables,
//! finalizers, the collector, errors, and the libraries called with odd
//! arguments. They may loop, recurse or allocate without end; the limits
//! must stop them.
//!
//! `deterministic` writes programs whose output can be compared with
//! lua5.4's: arithmetic, conversions, string formatting, the string, table,
//! math and utf8 libraries, where exactness is hardest (testing rule 3).
//! Nothing in them depends on addresses, hash order, time or memory.

use crate::rng::Rng;

const INTS: &[&str] = &[
    "0",
    "1",
    "-1",
    "2",
    "3",
    "7",
    "10",
    "-10",
    "255",
    "256",
    "1000",
    "2^31",
    "2^53",
    "math.maxinteger",
    "math.mininteger",
    "-9007199254740993",
    "0x7fffffffffffffff",
    "0xffffffffffffffff",
    "0x10",
    "-0x8000000000000000",
    "9007199254740993",
    "65535",
];
const FLOATS: &[&str] = &[
    "0.0",
    "-0.0",
    "0.5",
    "1.5",
    "-2.5",
    "1e308",
    "1e-308",
    "5e-324",
    "2^53+0.0",
    "3.14159",
    "math.huge",
    "-math.huge",
    "math.pi",
    "1/3",
    "1e15",
    "1e16",
    "-1e100",
    "123.456",
    "2^63",
    "-2^63",
    "0.1",
    "1e-7",
];
const STRINGS: &[&str] = &[
    "\"10\"",
    "\" 0x1F \"",
    "\"1e2\"",
    "\"  -3  \"",
    "\"0x7fffffffffffffff\"",
    "\"1.5\"",
    "\"abc\"",
    "\"\"",
    "\"9007199254740993\"",
    "\"inf\"",
    "\"nan\"",
    "\"0x1p4\"",
    "\"1e\"",
    "\" \"",
    "\"hello world\"",
    "\"a,b,,c\"",
    "\"\\0x\\0\"",
    "\"\\255\\128\"",
    "\"%d%%\"",
    "\"10.0\"",
    "\"-0\"",
    "\"0x\"",
    "\"1 2\"",
    "\"ñandú\"",
    "\"\\u{10FFFF}\"",
    "\"AbC\"",
];
const BINOPS: &[&str] = &[
    "+", "-", "*", "/", "//", "%", "^", "&", "|", "~", "<<", ">>", "..", "==", "~=", "<", "<=",
    ">", ">=", "and", "or",
];
const UNOPS: &[&str] = &["-", "not ", "~", "#"];
const PATTERNS: &[&str] = &[
    "\"%d+\"",
    "\"(%a+)\"",
    "\"%s*(.-)%s*$\"",
    "\"^%w\"",
    "\"[%p%c]\"",
    "\"(.)%1\"",
    "\"%b()\"",
    "\"%f[%w]%w+\"",
    "\".\"",
    "\"[^a-c]+\"",
    "\"()\"",
    "\"x*\"",
    "\"(h)(e)\"",
    "\"%z\"",
    "\"[%]]\"",
    "\"a-\"",
    "\"(%d)(%d)?\"",
    "\"[a-%%]\"",
];
const FORMATS: &[&str] = &[
    "%d", "%5d", "%-5d", "%05d", "%+d", "% d", "%x", "%X", "%#x", "%o", "%c", "%s", "%10s",
    "%-10s", "%.3s", "%q", "%f", "%.3f", "%10.2f", "%e", "%.0e", "%g", "%.14g", "%.3g", "%a", "%i",
    "%u", "%%", "%5.1s", "%#o", "%+.3e", "%G", "%E", "%.20f", "%99d", "%-+8.3f",
];
const PACKS: &[&str] = &[
    "\"i4\"",
    "\"<i8\"",
    "\">I2\"",
    "\"b\"",
    "\"B\"",
    "\"h\"",
    "\"d\"",
    "\"f\"",
    "\"s1\"",
    "\"z\"",
    "\"j\"",
    "\"J\"",
    "\"T\"",
    "\"<i3\"",
    "\"!4 i3 i8\"",
    "\"c5\"",
    "\"xI4\"",
];

pub struct Gen<'a> {
    rng: &'a mut Rng,
    depth: u32,
    out: String,
    locals: Vec<String>,
    next_name: u32,
}

impl<'a> Gen<'a> {
    pub fn new(rng: &'a mut Rng) -> Self {
        Gen {
            rng,
            depth: 0,
            out: String::new(),
            locals: Vec::new(),
            next_name: 0,
        }
    }

    fn name(&mut self) -> String {
        self.next_name += 1;
        format!("v{}", self.next_name)
    }

    fn line(&mut self, text: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    // ---- values that compare exactly ----

    fn number(&mut self) -> String {
        if self.rng.one_in(2) {
            self.rng.pick(INTS).to_string()
        } else {
            self.rng.pick(FLOATS).to_string()
        }
    }

    fn atom(&mut self) -> String {
        match self.rng.below(10) {
            0..=3 => format!("({})", self.rng.pick(INTS)),
            4..=6 => format!("({})", self.rng.pick(FLOATS)),
            7..=8 => self.rng.pick(STRINGS).to_string(),
            _ => self
                .rng
                .pick(&["true", "false", "nil", "{}", "{1, 2, 3}"])
                .to_string(),
        }
    }

    /// A value that prints the same in any engine: no tables.
    fn scalar(&mut self) -> String {
        match self.rng.below(8) {
            0..=2 => format!("({})", self.rng.pick(INTS)),
            3..=5 => format!("({})", self.rng.pick(FLOATS)),
            6 => self.rng.pick(STRINGS).to_string(),
            _ => self.rng.pick(&["true", "false", "nil"]).to_string(),
        }
    }

    fn arith(&mut self, depth: u32) -> String {
        if depth == 0 || self.rng.one_in(3) {
            return self.atom();
        }
        match self.rng.below(6) {
            0 => format!("{}({})", self.rng.pick(UNOPS), self.arith(depth - 1)),
            1 => {
                let f = self.rng.pick(&[
                    "math.floor",
                    "math.ceil",
                    "math.abs",
                    "math.tointeger",
                    "math.type",
                    "math.sqrt",
                    "math.exp",
                    "math.log",
                    "tonumber",
                    "math.ult",
                    "math.fmod",
                    "math.max",
                    "math.min",
                    "math.modf",
                    "select('#',",
                ]);
                let (a, b) = (self.arith(depth - 1), self.arith(depth - 1));
                if f.ends_with(',') {
                    format!("{f} {a}, {b})")
                } else if matches!(*f, "math.ult" | "math.fmod" | "math.max" | "math.min") {
                    format!("{f}({a}, {b})")
                } else {
                    format!("{f}({a})")
                }
            }
            2 => format!(
                "tonumber({}, {})",
                self.rng.pick(STRINGS),
                self.rng.pick(&["2", "8", "10", "16", "36", "37", "1"])
            ),
            _ => {
                let op = self.rng.pick(BINOPS);
                format!("({} {op} {})", self.arith(depth - 1), self.arith(depth - 1))
            }
        }
    }

    fn string_call(&mut self) -> String {
        let s = self.rng.pick(STRINGS).to_string();
        let i = self
            .rng
            .pick(&[
                "1",
                "2",
                "-1",
                "-3",
                "0",
                "10",
                "math.maxinteger",
                "math.mininteger",
                "3.0",
                "1.5",
            ])
            .to_string();
        let j = self
            .rng
            .pick(&["1", "2", "-1", "-2", "0", "100", "math.maxinteger"])
            .to_string();
        let pat = self.rng.pick(PATTERNS).to_string();
        match self.rng.below(16) {
            0 => format!("string.sub({s}, {i}, {j})"),
            1 => format!(
                "string.rep({s}, {}, {})",
                self.rng.pick(&["0", "1", "3", "-1", "2.0"]),
                self.rng.pick(&["nil", "\",\"", "\"\""])
            ),
            2 => format!("string.byte({s}, {i}, {j})"),
            3 => format!(
                "string.char({}, {})",
                self.rng.pick(&["65", "0", "255", "256", "-1", "97.0"]),
                self.rng.pick(&["66", "10"])
            ),
            4 => format!(
                "string.find({s}, {pat}, {i}, {})",
                self.rng.pick(&["nil", "true", "false"])
            ),
            5 => format!("string.match({s}, {pat}, {i})"),
            6 => format!(
                "string.gsub({s}, {pat}, {}, {})",
                self.rng.pick(&[
                    "\"%0%0\"",
                    "\"<%1>\"",
                    "{a=1}",
                    "string.upper",
                    "\"%%\"",
                    "\"%2\""
                ]),
                self.rng.pick(&["nil", "1", "0", "-1"])
            ),
            7 => format!(
                "(function() local t = {{}} for a, b in string.gmatch({s}, {pat}) do t[#t+1] = tostring(a) .. tostring(b) end return table.concat(t, '|') end)()"
            ),
            8 => {
                let f = self.rng.pick(FORMATS);
                format!("string.format(\"[{f}]\", {})", self.scalar())
            }
            9 => format!("string.upper({s}), string.lower({s}), string.reverse({s}), #{s}"),
            10 => format!("utf8.len({s}, {i}, {j})"),
            11 => format!(
                "utf8.char({}, {})",
                self.rng.pick(&["72", "0x10FFFF", "0x7FFFFFFF", "-1", "0"]),
                self.rng.pick(&["228", "8364"])
            ),
            12 => format!("utf8.codepoint({s}, {i}, {j})"),
            13 => format!("utf8.offset({s}, {i}, {j})"),
            14 => {
                let f = self.rng.pick(PACKS);
                format!("string.unpack({f}, string.pack({f}, {}))", self.number())
            }
            _ => format!("string.format(\"%q\", {})", self.scalar()),
        }
    }

    fn table_call(&mut self) -> String {
        // No holes: the length of a table with one may be either border.
        let t = self
            .rng
            .pick(&[
                "{1, 2, 3}",
                "{}",
                "{'a', 'b', 'c', 'd'}",
                "{3, 1, 2, 5, 4}",
                "{n = 1}",
            ])
            .to_string();
        let k = self
            .rng
            .pick(&["1", "2", "0", "-1", "4", "#t + 1", "math.maxinteger"])
            .to_string();
        match self.rng.below(8) {
            0 => format!(
                "(function() local t = {t} table.insert(t, {k}, 'x') return table.concat(t, ',') end)()"
            ),
            1 => format!(
                "(function() local t = {t} local r = table.remove(t, {k}) return r, #t end)()"
            ),
            2 => format!(
                "table.concat({t}, {}, {}, {})",
                self.rng.pick(&["','", "''", "1"]),
                self.rng.pick(&["1", "2", "0"]),
                self.rng.pick(&["3", "-1", "2"])
            ),
            3 => format!(
                "table.unpack({t}, {}, {})",
                self.rng.pick(&["1", "2", "-1", "0"]),
                self.rng.pick(&["3", "2", "nil", "0"])
            ),
            4 => format!(
                "(function() local t = {t} table.sort(t{}) return table.concat(t, ',') end)()",
                self.rng.pick(&["", ", function(a, b) return a > b end"])
            ),
            5 => format!(
                "(function() local t = {t} table.move(t, {}, {}, {}) return table.concat(t, ',') end)()",
                self.rng.pick(&["1", "2"]),
                self.rng.pick(&["3", "1"]),
                self.rng.pick(&["2", "4", "1"])
            ),
            6 => format!(
                "select({}, 'a', 'b', 'c')",
                self.rng.pick(&["1", "2", "-1", "-3", "'#'", "4", "0"])
            ),
            _ => format!("#{t}, next({{}}), rawlen({t}), rawequal({t}, {t})"),
        }
    }

    /// A program whose output lua5.4 must print the same.
    pub fn deterministic(mut self, lines: usize) -> String {
        self.out.push_str(SHOW);
        for _ in 0..lines {
            let e = match self.rng.below(22) {
                0..=4 => {
                    let d = 1 + self.rng.below(3) as u32;
                    self.arith(d)
                }
                5..=7 => self.string_call(),
                8..=9 => self.table_call(),
                10 => self.program(),
                11 => self.failure(),
                12 => self.libcall(),
                13 => self.metaops(),
                14 => self.coroutines(),
                15 => self.lines(),
                16 => self.traceback(),
                17 => self.closing(),
                18 => self.line_hook(),
                19 => self.finalizing(),
                _ => self.syntax(),
            };
            self.out
                .push_str(&format!("try(function() return {e} end)\n"));
        }
        self.out
    }

    /// Objects with `__gc` left as garbage just before calls whose results
    /// run up to the top of the stack, with the collector set to run
    /// often: finalizers start between a list of values and what takes
    /// it. The finalizers allocate, fail, yield, collect or keep their
    /// object, and change nothing compared; what the takers count is
    /// compared, round by round.
    fn finalizing(&mut self) -> String {
        let make = *self.rng.pick(&[
            "table.unpack(T, 1, m)",
            "string.byte(S, 1, m)",
            "lua_unpack(T, 1, m)",
            "tail(m)",
            "pass(table.unpack(T, 1, m))",
            "select(2, table.unpack(T, 1, m))",
            "coroutine.resume(coroutine.create(lua_unpack), T, 1, m)",
            "coroutine.wrap(lua_unpack)(T, 1, m)",
            "pcall(table.unpack, T, 1, m)",
            "string.unpack(string.rep('b', m), S)",
        ]);
        let take = *self.rng.pick(&[
            "select('#', {make})",
            "#{{make}}",
            "count({make})",
            "table.pack({make}).n",
            "select(2, pcall(count, {make}))",
            "count(pass({make}))",
        ]);
        let take = take.replace("{make}", make);
        let fin = *self.rng.pick(&[
            "local x = {} for i = 1, 8 do x[i] = {} end",
            "error('in gc')",
            "keep[#keep + 1] = o",
            "collectgarbage('step', 0)",
            "coroutine.yield()",
            "setmetatable({}, getmetatable(o))",
            "local s = string.rep('x', 100) .. tostring(#keep)",
        ]);
        let gc = *self.rng.pick(&[
            "collectgarbage('incremental', 10, 400, 0)",
            "collectgarbage('incremental', 50, 100, 1)",
            "collectgarbage('incremental', 100, 200, 2)",
            "collectgarbage('generational')",
        ]);
        let size = *self
            .rng
            .pick(&["r", "r * 7 % 300 + 1", "r * 37 % 1500 + 1"]);
        let rounds = *self.rng.pick(&["30", "100", "300"]);
        let run = *self.rng.pick(&["body", "coroutine.wrap(body)"]);
        format!(
            "(function() local keep = {{}} \
             local gcmt = {{__gc = function(o) {fin} end}} \
             local T = {{}} for i = 1, 1500 do T[i] = i end local S = string.rep('a', 1500) \
             local function count(...) return select('#', ...) end \
             local function pass(...) return ... end \
             local function lua_unpack(t, i, j) return table.unpack(t, i, j) end \
             local function tail(m) return lua_unpack(T, 1, m) end \
             local got = {{}} \
             local function body() for r = 1, {rounds} do local m = {size} \
               for i = 1, r % 4 + 1 do setmetatable({{}}, gcmt) end \
               for i = 1, r % 11 do local _ = {{}} end \
               got[r] = {take} end end \
             {gc} \
             local ok, e = pcall({run}) \
             collectgarbage('incremental', 200, 100, 13) \
             local sum = 0 for r = 1, #got do sum = sum + got[r] * r end \
             return ok, e, #got, sum end)()"
        )
    }

    /// To-be-closed variables in nested blocks, loops and a wrapped
    /// coroutine, left by their end, `break`, `return` or an error; some
    /// `__close` handlers fail and some values cannot be closed. The order
    /// of the closes, what each is given, and what `pcall` returns,
    /// compared.
    fn closing(&mut self) -> String {
        let mut n = 0;
        let body = self.closing_block(0, false, &mut n);
        format!(
            "(function() local log = {{}} \
             local function obj(name, fail) return setmetatable({{}}, {{__close = function(_, e) \
             log[#log + 1] = name .. ':' .. tostring(e) if fail then error(name .. '!', 0) end end}}) end \
             local ok, r = pcall(function() {body} end) \
             return ok, r, table.concat(log, ' ') end)()"
        )
    }

    fn closing_block(&mut self, depth: usize, in_loop: bool, n: &mut usize) -> String {
        let mut out = String::new();
        for _ in 0..1 + self.rng.below(4) {
            let choice = if depth >= 3 {
                self.rng.below(3)
            } else {
                self.rng.below(9)
            };
            let s = match choice {
                0 | 1 => {
                    *n += 1;
                    let fail = if self.rng.one_in(4) { "true" } else { "false" };
                    format!("local c{n} <close> = obj('c{n}', {fail})")
                }
                2 => match self.rng.below(6) {
                    0 => "error('E', 0)".to_string(),
                    1 => "return 'R'".to_string(),
                    2 if in_loop => "break".to_string(),
                    3 => {
                        *n += 1;
                        let v = self.rng.pick(&["nil", "false", "1"]);
                        format!("local c{n} <close> = {v}")
                    }
                    _ => "log[#log + 1] = 'x'".to_string(),
                },
                3 | 4 => format!("do {} end", self.closing_block(depth + 1, in_loop, n)),
                5 => format!(
                    "for i = 1, 2 do {} end",
                    self.closing_block(depth + 1, true, n)
                ),
                6 => format!(
                    "if true then {} end",
                    self.closing_block(depth + 1, in_loop, n)
                ),
                7 => format!(
                    "local co = coroutine.wrap(function() {} coroutine.yield() {} end) co() co()",
                    self.closing_block(depth + 1, false, n),
                    self.closing_block(depth + 1, false, n)
                ),
                _ => format!(
                    "log[#log + 1] = tostring((select(2, pcall(function() {} end))))",
                    self.closing_block(depth + 1, false, n)
                ),
            };
            out.push_str(&s);
            out.push(' ');
            // Nothing may follow these in a block.
            if s == "break" || s == "return 'R'" {
                break;
            }
        }
        out
    }

    /// A chain of one to four functions, each calling the next in some
    /// way (plainly, by a tail call, as a method, a field, a global, an
    /// alias, through a metamethod or `coroutine.wrap`), the last failing
    /// somehow, run under `xpcall` with `debug.traceback`: how each level
    /// is named and placed, compared. Only the chunk's own lines are kept.
    fn traceback(&mut self) -> String {
        let depth = 1 + self.rng.below(4);
        let mut src = String::from("local t = {} ");
        let fail = *self.rng.pick(&[
            "error('boom')",
            "error('up', 2)",
            "local x = nil + 1",
            "string.rep()",
            "return nil .. 'x'",
            "error()",
            "local t = nil return t.x",
        ]);
        src.push_str(&format!("local function f{depth}() {fail} end "));
        for i in (1..depth).rev() {
            let next = i + 1;
            let call = match self.rng.below(9) {
                0 => format!("f{next}()"),
                1 => format!("return f{next}()"),
                2 => format!("local r = f{next}() return r"),
                3 => format!("t.f{next} = f{next} t.f{next}()"),
                4 => format!("function t:m{next}() return f{next}() end t:m{next}()"),
                5 => format!("G{next} = f{next} G{next}()"),
                6 => format!("local g = f{next} g()"),
                7 => format!(
                    "local o = setmetatable({{}}, {{__index = function() return f{next}() end}}) \
                     return o.x"
                ),
                _ => format!("return coroutine.wrap(f{next})()"),
            };
            src.push_str(&format!("local function f{i}() {call} end "));
        }
        src.push_str("f1()");
        format!(
            "(function() local f, e = load({src:?}, '=s') if not f then return e end \
             local ok, m = xpcall(f, debug.traceback) \
             return ok, (tostring(m):gsub('\\n[^\\n]*%.lua:[^\\n]*', '')) end)()"
        )
    }

    /// A small program as one expression, about how code runs rather
    /// than what values come out: calls with missing and extra arguments,
    /// tail calls, varargs, closures and their upvalues, objects with
    /// `__index` chains, table fields set, cleared and set again, loops
    /// with `break` and `goto`. What it returns depends on no hash order.
    fn program(&mut self) -> String {
        let n = *self.rng.pick(&["0", "1", "2", "7", "100", "10000"]);
        let x = self.scalar();
        let y = self.scalar();
        let body = match self.rng.below(9) {
            // A tail-recursive loop, its accumulator of any type.
            0 => format!(
                "local function f(n, acc) if n <= 0 then return acc end return f(n - 1, acc + {x}) end \
                 return f({n}, {y})"
            ),
            // Mutual recursion through tail calls.
            1 => format!(
                "local even, odd \
                 function even(n) if n == 0 then return true end return odd(n - 1) end \
                 function odd(n) if n == 0 then return false end return even(n - 1) end \
                 return even({n}), odd({n}), {x}"
            ),
            // Arguments passed on: fewer, more, through varargs.
            2 => {
                let args: Vec<String> = (0..self.rng.below(5)).map(|_| self.scalar()).collect();
                let args = args.join(", ");
                let via = self.rng.pick(&[
                    "return g(...)",
                    "return g(select(2, ...))",
                    "return (g(...))",
                    "local r = {g(...)} return r[1], r[2], r[3], #r",
                    "return select('#', ...), g({x}, ...)",
                ]);
                let via = via.replace("{x}", &x);
                format!(
                    "local function g(a, b, c) return c, b, a end \
                     local function h(...) {via} end return h({args})"
                )
            }
            // Objects: fields read, updated, added; methods through a
            // two-level `__index` chain; a method that returns `self`.
            3 => format!(
                "local Base = {{}} Base.__index = Base \
                 function Base.new(v) return setmetatable({{v = v, n = 0}}, Base) end \
                 function Base:get() return self.v end \
                 function Base:add(d) self.v = self.v + d self.n = self.n + 1 return self end \
                 local D = setmetatable({{}}, {{__index = Base}}) D.__index = D \
                 function D.new(v) return setmetatable(Base.new(v), D) end \
                 function D:both() return self:get(), self.n end \
                 local o = D.new({x}) \
                 for i = 1, {n} % 50 do o:add(i) end \
                 o.extra = {y} \
                 return o:both(), o.extra, rawget(o, 'get'), o.missing, getmetatable(o) == D"
            ),
            // String keys, short and long, set, cleared and set again;
            // counted in sorted order.
            4 => {
                let prefix = self.rng.pick(&["'k'", "string.rep('long key ', 6)"]);
                format!(
                    "local t, p = {{}}, {prefix} \
                     for i = 1, {n} % 300 do t[p .. (i % 37)] = i end \
                     t[p .. 1] = nil t[p .. 2] = nil t[p .. 1] = {x} \
                     local keys = {{}} for k in pairs(t) do keys[#keys + 1] = k end \
                     table.sort(keys) \
                     return #keys, t[p .. 1], t[p .. 2], t[p .. 3], keys[1] == (p .. 0) or keys[1]"
                )
            }
            // Closures over loop variables and shared upvalues.
            5 => format!(
                "local fs, shared = {{}}, 0 \
                 for i = 1, {n} % 40 do fs[i] = function(d) shared = shared + d return i end end \
                 local function call(f, d) return f(d) end \
                 local s = 0 for i = 1, #fs do s = s + call(fs[i], i) end \
                 return s, shared, #fs"
            ),
            // Loops left by break, goto and return.
            6 => format!(
                "local s = 0 \
                 for i = 1, {n} do \
                   if i % 3 == 0 then goto continue end \
                   s = s + i \
                   if s > 1000 then break end \
                   ::continue:: \
                 end \
                 local j = 0 repeat j = j + 1 until j * j >= {n} \
                 local w = 0 while true do w = w + 1 if w >= 3 then return s, j, w, {x} end end"
            ),
            // A metamethod in the middle of a call chain, results through it.
            7 => format!(
                "local mt = {{__call = function(self, a, b) return b, a end, \
                 __index = function(t, k) return k end}} \
                 local o = setmetatable({{}}, mt) \
                 local function f(...) return o(...) end \
                 return f({x}, {y}), o.field, o[1]"
            ),
            // pcall and error through tail calls and varargs.
            _ => format!(
                "local function fail(v) error(v, 0) end \
                 local function wrap(...) return fail(...) end \
                 return select('#', pcall(wrap, {x})), pcall(wrap, {y})"
            ),
        };
        format!("(function() {body} end)()")
    }

    /// An operation that fails on a value from somewhere, for the error
    /// message: C Lua names the value by where it came from (a local, a
    /// global, a field, an upvalue, a method, a constant), and moonlet must
    /// find the same name.
    fn failure(&mut self) -> String {
        let body = self.failure_body();
        format!("select(2, pcall(function() {body} end))")
    }

    /// A failure as in `failure`, its source spread over lines at random
    /// (spaces become line breaks, and so may the places before `.`, `:`,
    /// `(` and `[` after a name or a bracket), loaded as a chunk: the
    /// error's line follows C Lua's rules for code over several lines
    /// (where calls, links of chains, operators, stores and checks are).
    /// Blocks with loops, conditions, closes, `break`, `return` and
    /// errors, spread over lines at random, run under a line hook: the
    /// lines it reports (where C Lua puts each instruction), compared.
    fn line_hook(&mut self) -> String {
        let mut n = 0;
        let body = self.closing_block(0, false, &mut n);
        let body = format!(
            "local log = {{}} local function obj(name, fail) return setmetatable({{}}, \
             {{__close = function(_, e) log[#log + 1] = name if fail then error(name .. '!', 0) end end}}) end \
             {body} return #log"
        );
        let src = self.split_lines(&body);
        format!(
            "(function() local f, e = load({src:?}, '=s') if not f then return e end \
             local t = {{}} debug.sethook(function(_, l) t[#t + 1] = l end, 'l') \
             local ok, r = pcall(f) debug.sethook() \
             return ok, r, table.concat(t, ' ') end)()"
        )
    }

    fn lines(&mut self) -> String {
        let body = self.failure_body();
        let src = self.split_lines(&body);
        format!(
            "(function() local f, e = load({src:?}, '=s') if not f then return e end \
             return select(2, pcall(f)) end)()"
        )
    }

    /// `body` with a line break at random where a space is, or before a
    /// `.`, `:`, `(` or `[` after a name (not in strings or operators).
    fn split_lines(&mut self, body: &str) -> String {
        let bytes = body.as_bytes();
        let mut src = String::new();
        let mut quote = None;
        for (i, &c) in bytes.iter().enumerate() {
            let prev = if i > 0 { bytes[i - 1] } else { b' ' };
            let next = bytes.get(i + 1).copied().unwrap_or(b' ');
            let after_name = prev.is_ascii_alphanumeric() || matches!(prev, b'_' | b')' | b']');
            let in_operator = match c {
                b'.' => {
                    prev == b'.' || next == b'.' || prev.is_ascii_digit() || next.is_ascii_digit()
                }
                b':' => prev == b':' || next == b':',
                _ => false,
            };
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == b'\'' || c == b'"' => quote = Some(c),
                None if c == b' ' && self.rng.one_in(2) => {
                    src.push('\n');
                    continue;
                }
                None if matches!(c, b'.' | b':' | b'(' | b'[')
                    && after_name
                    && !in_operator
                    && self.rng.one_in(2) =>
                {
                    src.push('\n');
                }
                None => {}
            }
            src.push(c as char);
        }
        src
    }

    /// The body of a failing operation: a value from some kind of source,
    /// and an operation on it.
    fn failure_body(&mut self) -> String {
        let value = *self.rng.pick(&[
            "nil", "true", "1", "1.5", "'str'", "'10'", "{}", "print", "2^63",
        ]);
        // (set-up, the expression naming the value)
        let (setup, v) = match self.rng.below(8) {
            0 => (format!("local v = {value}"), "v".to_string()),
            1 => (format!("G_v = {value}"), "G_v".to_string()),
            2 => (format!("local t = {{f = {value}}}"), "t.f".to_string()),
            3 => (
                format!("local t, k = {{key = {value}}}, 'key'"),
                "t[k]".to_string(),
            ),
            4 => (format!("local t = {{{value}}}"), "t[1]".to_string()),
            5 => (
                format!("local u = {value} local function inner() return u end"),
                "u".to_string(),
            ),
            6 => (String::new(), format!("({value})")),
            _ => (
                format!("local function get() return {value} end"),
                "get()".to_string(),
            ),
        };
        let op = *self.rng.pick(&[
            "return V.y",
            "return V()",
            "return V + 1",
            "return 1 - V",
            "return -V",
            "return V // 0",
            "return V % 0",
            "return V .. 's'",
            "return V < 1",
            "return V <= V",
            "return #V",
            "return V & 1",
            "return ~V",
            "return V << 1",
            "V.y = 1",
            "V[nil] = 1",
            "return V:m()",
            "for i = 1, V do break end",
            "for i = V, 2 do break end",
            "for i = 1, 2, V do break end",
            "return ('x'):rep(V)",
            "return string.sub(V)",
            "return math.floor(V)",
            "return table.concat({V})",
            "return setmetatable(V, {})",
            "return ipairs(V)",
        ]);
        // An upvalue is only one inside a function.
        let op = op.replace('V', &v);
        if v == "u" {
            format!("{setup} return (function() {op} end)()")
        } else {
            format!("{setup} {op}")
        }
    }

    /// A library function called with 0 to 4 odd arguments, through
    /// `pcall`: what it returns or the error it raises, compared. Left out:
    /// what prints, addresses (`tostring`, `%s` of a table), the clock,
    /// unseeded randomness, and `math.atan`, which Debian's lua5.4 (built
    /// with the 5.3 names) calls `math.atan2` in messages.
    fn libcall(&mut self) -> String {
        const FUNCS: &[&str] = &[
            "assert",
            "error",
            "getmetatable",
            "ipairs",
            "load",
            "next",
            "pairs",
            "pcall",
            "rawequal",
            "rawget",
            "rawlen",
            "rawset",
            "select",
            "setmetatable",
            "tonumber",
            "type",
            "xpcall",
            "string.byte",
            "string.char",
            "string.find",
            "string.format",
            "string.gmatch",
            "string.gsub",
            "string.len",
            "string.lower",
            "string.match",
            "string.rep",
            "string.reverse",
            "string.sub",
            "string.upper",
            "string.pack",
            "string.packsize",
            "string.unpack",
            "table.concat",
            "table.insert",
            "table.move",
            "table.pack",
            "table.remove",
            "table.sort",
            "table.unpack",
            "math.abs",
            "math.ceil",
            "math.floor",
            "math.fmod",
            "math.max",
            "math.min",
            "math.modf",
            "math.sqrt",
            "math.tointeger",
            "math.type",
            "math.ult",
            "math.exp",
            "math.log",
            "utf8.char",
            "utf8.codepoint",
            "utf8.codes",
            "utf8.len",
            "utf8.offset",
            "coroutine.create",
            "coroutine.isyieldable",
            "coroutine.status",
            "coroutine.wrap",
            "coroutine.close",
            "coroutine.resume",
        ];
        const SCALARS: &[&str] = &[
            "nil",
            "true",
            "false",
            "0",
            "1",
            "-1",
            "2",
            "3",
            "10",
            "255",
            "256",
            "-0.0",
            "0.5",
            "1.5",
            "-2.5",
            "1e308",
            "1/0",
            "-1/0",
            "0/0",
            "math.maxinteger",
            "math.mininteger",
            "2^53",
            "2^63",
            "''",
            "'abc'",
            "'10'",
            "' 0x10 '",
            "'1e2'",
            "'%d+'",
            "'(a)'",
            "'[a-'",
            "'%'",
            "'i4'",
            "'<i8'",
            "'z'",
            "'s1'",
            "'%5.2f'",
            "'%q'",
            "'%d %x'",
            "'\\0'",
            "'\\255'",
            "'\u{F1}'",
            "'a.b'",
            "-3",
            "-2",
            "4",
            "8",
            "16",
            "36",
            "37",
            "'-0x10'",
            "'1.5e3'",
            "'  12  '",
            "'0x'",
            "'\\xff\\xfe'",
            "'\\xe4\\xb8\\xad'",
            "'\\xf4\\x90\\x80\\x80'",
            "'%5s'",
            "'%-5d'",
            "'%.3f'",
            "'%x'",
            "'%c'",
            "'%a'",
            "'%g'",
            "'%i'",
            "'%10.4s'",
            "'%+.0e'",
            "'>!4 i3'",
            "'c3'",
            "'j'",
            "'n'",
            "'!'",
            "'%b()'",
            "'%f[%a]'",
            "'(%d+)-(%d+)'",
            "'.-'",
            "'^a'",
        ];
        const OTHERS: &[&str] = &[
            "{}",
            "{1, 2, 3}",
            "{'b', 'a', 'c'}",
            "{3, 1, 2}",
            "type",
            "function() end",
            "function(a, b) return a < b end",
            "setmetatable({}, {__index = function() return 1 end})",
            "setmetatable({}, {__len = function() return 2 end})",
            "coroutine.create(function() end)",
        ];
        let f = *self.rng.pick(FUNCS);
        // `format` with a table or a function would print an address.
        let scalars_only = f == "string.format";
        let n = self.rng.below(5);
        let args: Vec<String> = (0..n)
            .map(|_| {
                if scalars_only || self.rng.below(4) != 0 {
                    self.rng.pick(SCALARS).to_string()
                } else {
                    self.rng.pick(OTHERS).to_string()
                }
            })
            .collect();
        if args.is_empty() {
            format!("pcall({f})")
        } else {
            format!("pcall({f}, {})", args.join(", "))
        }
    }

    /// A metatable with some of the events, each answering with what it
    /// was asked (event and operand types), so which one ran shows.
    fn some_metatable(&mut self, tag: &str) -> String {
        let mut fields = Vec::new();
        for ev in [
            "add", "sub", "mul", "div", "mod", "pow", "idiv", "band", "bor", "bxor", "shl", "shr",
            "concat",
        ] {
            if self.rng.below(3) == 0 {
                fields.push(format!(
                    "__{ev} = function(x, y) return '{tag}{ev}:' .. type(x) .. ',' .. type(y) end"
                ));
            }
        }
        for ev in ["unm", "bnot", "len"] {
            if self.rng.below(3) == 0 {
                fields.push(format!("__{ev} = function(x) return '{tag}{ev}' end"));
            }
        }
        // `__lt` never without `__le`: the reference lua5.4 is built with
        // LUA_COMPAT_5_3, where `a <= b` then falls back to `not (b < a)`;
        // the 5.4 manual, which moonlet follows, has no such fallback.
        let order: &[&str] = match self.rng.below(4) {
            0 => &[],
            1 => &["le"],
            _ => &["lt", "le"],
        };
        let eq: &[&str] = if self.rng.below(2) == 0 { &["eq"] } else { &[] };
        for ev in eq.iter().chain(order) {
            let answer = self.rng.pick(&["true", "false", "nil", "1", "'yes'", "0"]);
            fields.push(format!("__{ev} = function(x, y) return {answer} end"));
        }
        match self.rng.below(4) {
            0 => fields.push("__index = {k = 'from table', [1] = 'one'}".into()),
            1 => fields.push(format!(
                "__index = function(t, k) return '{tag}index:' .. type(k) end"
            )),
            2 => fields.push(
                "__index = setmetatable({}, {__index = function(t, k) return 'deep' end})".into(),
            ),
            _ => {}
        }
        if self.rng.below(2) == 0 {
            fields.push("__newindex = function(t, k, v) rawset(t, 'set', type(v)) end".into());
        }
        if self.rng.below(2) == 0 {
            fields.push(format!(
                "__call = function(self, ...) return '{tag}call:' .. select('#', ...) end"
            ));
        }
        format!("{{{}}}", fields.join(", "))
    }

    /// An operator applied to objects with metamethods and to other
    /// values, as C Lua chooses and calls the metamethods.
    fn metaops(&mut self) -> String {
        let mta = self.some_metatable("a");
        let mtb = if self.rng.below(3) == 0 {
            "mta".to_string()
        } else {
            self.some_metatable("b")
        };
        let other = *self
            .rng
            .pick(&["b", "a", "1", "2.5", "'10'", "'x'", "nil", "true", "{}"]);
        let op = *self.rng.pick(&[
            "a + X",
            "X + a",
            "a - X",
            "a * X",
            "a / X",
            "a % X",
            "a ^ X",
            "a // X",
            "a & X",
            "X | a",
            "a ~ X",
            "a << X",
            "X >> a",
            "-a",
            "~a",
            "#a",
            "a .. X",
            "X .. a",
            "a == X",
            "a ~= X",
            "a < X",
            "X < a",
            "a <= X",
            "a > X",
            "X >= a",
            "a(X)",
            "a(X, X)",
            "a.k",
            "a[1]",
            "a[X]",
            "a.missing",
            "rawequal(a, X)",
            "rawlen(a)",
            "(function() a.k = X return rawget(a, 'set'), rawget(a, 'k') end)()",
            "(function() a[1] = X return rawget(a, 'set'), rawget(a, 1) end)()",
        ]);
        let op = op.replace('X', other);
        format!(
            "(function() local mta = {mta} local a = setmetatable({{}}, mta) \
             local b = setmetatable({{}}, {mtb}) return {op} end)()"
        )
    }

    /// A coroutine driven through a random sequence: what passes through
    /// resume and yield, statuses, errors and their objects, to-be-closed
    /// variables, close, wrap, resuming a dead or a running coroutine, and
    /// yields inside pcall. Everything is logged as text, without
    /// addresses.
    fn coroutines(&mut self) -> String {
        let v = |g: &mut Self| -> String {
            g.rng
                .pick(&["1", "'s'", "nil", "true", "2.5", "{}", "'x'", "0"])
                .to_string()
        };
        let mut body = Vec::new();
        for _ in 0..1 + self.rng.below(5) {
            let line = match self.rng.below(11) {
                0 | 1 => format!("L('y', coroutine.yield({}, {}))", v(self), v(self)),
                2 => format!("L('py', pcall(coroutine.yield, {}))", v(self)),
                3 => format!("error({})", self.rng.pick(&["'boom'", "{}", "nil", "42"])),
                4 => "local t <close> = setmetatable({}, {__close = function(_, e) L('close', e) end})"
                    .to_string(),
                5 => "L('yieldable', coroutine.isyieldable())".to_string(),
                6 => "L('main', select(2, coroutine.running()))".to_string(),
                7 => "L('self', coroutine.status(CO))".to_string(),
                8 => "L('again', coroutine.resume(CO))".to_string(),
                9 => format!("return {}, {}", v(self), v(self)),
                _ => format!("L('w', pcall(coroutine.wrap(function(...) coroutine.yield(...) error('inner') end), {}))", v(self)),
            };
            body.push(line);
        }
        let wrap = self.rng.below(3) == 0;
        let mut driver = Vec::new();
        for _ in 0..1 + self.rng.below(5) {
            let step = if wrap {
                match self.rng.below(2) {
                    0 => format!("L('call', pcall(CO, {}))", v(self)),
                    _ => format!("L('call', pcall(CO, {}, {}))", v(self), v(self)),
                }
            } else {
                match self.rng.below(5) {
                    0 | 1 => format!(
                        "L('resume', coroutine.resume(CO, {}, {}))",
                        v(self),
                        v(self)
                    ),
                    2 => "L('status', coroutine.status(CO))".to_string(),
                    3 => "L('close', coroutine.close(CO))".to_string(),
                    _ => "L('resume', coroutine.resume(CO))".to_string(),
                }
            };
            driver.push(step);
        }
        let make = if wrap {
            "coroutine.wrap"
        } else {
            "coroutine.create"
        };
        format!(
            "(function() local log = {{}} \
             local function L(tag, ...) local o = {{tag}} for i = 1, select('#', ...) do \
               local x = select(i, ...) local t = type(x) \
               o[#o + 1] = (t == 'string' and x) or (t == 'number' and string.format('%.14g', x)) \
                 or (t == 'boolean' and tostring(x)) or t end \
               log[#log + 1] = table.concat(o, ',') end \
             local CO CO = {make}(function(...) L('args', ...) {} end) \
             {} \
             return table.concat(log, ' | ') end)()",
            body.join(" "),
            driver.join(" ")
        )
    }

    /// Source that is nearly Lua, loaded: the syntax error C Lua reports
    /// for it (or none), compared, message and line.
    fn syntax(&mut self) -> String {
        const PIECES: &[&str] = &[
            "local",
            "x",
            "y",
            "=",
            "==",
            "~=",
            "function",
            "end",
            "if",
            "then",
            "else",
            "elseif",
            "while",
            "do",
            "for",
            "in",
            "repeat",
            "until",
            "return",
            "break",
            "goto",
            "::lbl::",
            "lbl",
            "(",
            ")",
            "{",
            "}",
            "[",
            "]",
            ",",
            ";",
            ".",
            "..",
            "...",
            ":",
            "::",
            "+",
            "-",
            "*",
            "/",
            "//",
            "%",
            "^",
            "#",
            "&",
            "~",
            "|",
            "<<",
            ">>",
            "<",
            "<=",
            ">",
            ">=",
            "and",
            "or",
            "not",
            "nil",
            "true",
            "false",
            "1",
            "0x10",
            "3.5",
            "1e",
            "0x",
            "3..4",
            "0xg",
            "1e+",
            ".5",
            "08",
            "'s'",
            "\"s\"",
            "'unfinished",
            "\"a\\q\"",
            "'\\x4'",
            "'\\u{110000000}'",
            "'\\999'",
            "'\\z  \n x'",
            "[[long]]",
            "[==[long]==]",
            "[=[unfinished",
            "--c\n",
            "--[[c]]",
            "--[==[unfinished",
            "\n",
            "<const>",
            "<close>",
            "<bad>",
            "@",
            "$",
            "!",
            "`",
            "\\",
            "\x01",
            "\u{e9}",
        ];
        let n = 1 + self.rng.below(8);
        let mut src = String::new();
        for _ in 0..n {
            src.push_str(self.rng.pick(PIECES));
            src.push(' ');
        }
        // As a Lua string literal: every byte that is not plain printable
        // ASCII as an escape.
        let mut lit = String::from("\"");
        for &b in src.as_bytes() {
            match b {
                b'"' | b'\\' => {
                    lit.push('\\');
                    lit.push(b as char);
                }
                0x20..=0x7e => lit.push(b as char),
                _ => lit.push_str(&format!("\\{b}")),
            }
        }
        lit.push('"');
        format!("select('#', load({lit}, '=s')), select(2, load({lit}, '=s'))")
    }

    // ---- chaos ----

    fn expr(&mut self) -> String {
        if self.depth > 6 {
            return self.atom();
        }
        match self.rng.below(14) {
            0..=2 => self.atom(),
            3 => {
                let d = self.rng.below(3) as u32;
                self.arith(d)
            }
            4 if !self.locals.is_empty() => self.rng.pick(&self.locals).clone(),
            5 => self.string_call(),
            6 => self.table_call(),
            7 => {
                self.depth += 1;
                let body = self.block(2);
                self.depth -= 1;
                format!("function(...) {body} return ... end")
            }
            8 => format!("setmetatable({{}}, {})", self.metatable()),
            9 => format!(
                "coroutine.wrap(function(...) {} return ... end)",
                self.yieldy()
            ),
            10 => format!("select('#', {}, {})", self.expr(), self.expr()),
            11 => format!("load({:?})", self.small_chunk()),
            12 => format!("pcall({}, {})", self.expr(), self.expr()),
            _ => format!("{{{}, {}, x = {}}}", self.expr(), self.expr(), self.expr()),
        }
    }

    fn small_chunk(&mut self) -> String {
        let parts = [
            "return 1",
            "return ...",
            "x = 1",
            "error('in load')",
            "return function() end",
            "local a <const> = 1; return a",
            "goto l; ::l::",
            "return 1 +",
            "local t <close> = nil",
        ];
        self.rng.pick(&parts).to_string()
    }

    fn yieldy(&mut self) -> String {
        let n = self.rng.below(4);
        let mut s = String::new();
        for _ in 0..n {
            s.push_str(&format!("coroutine.yield({}) ", self.atom()));
        }
        s
    }

    fn metatable(&mut self) -> String {
        let events = [
            "__index",
            "__newindex",
            "__call",
            "__add",
            "__sub",
            "__mul",
            "__div",
            "__mod",
            "__pow",
            "__unm",
            "__idiv",
            "__band",
            "__bor",
            "__bxor",
            "__shl",
            "__shr",
            "__bnot",
            "__concat",
            "__len",
            "__eq",
            "__lt",
            "__le",
            "__tostring",
            "__name",
            "__close",
            "__gc",
            "__mode",
            "__metatable",
            "__pairs",
        ];
        let mut fields = Vec::new();
        for _ in 0..1 + self.rng.below(4) {
            let ev = *self.rng.pick(&events);
            let value = match ev {
                "__mode" => self.rng.pick(&["'k'", "'v'", "'kv'"]).to_string(),
                "__name" | "__metatable" => "'X'".to_string(),
                "__index" | "__newindex" if self.rng.one_in(2) => self
                    .rng
                    .pick(&[
                        "{}",
                        "{a = 1}",
                        "setmetatable({}, {__index = function() return 1 end})",
                    ])
                    .to_string(),
                _ => {
                    let r = self.atom();
                    let action = self.rng.pick(&[
                        "return a",
                        "return b",
                        "error('in metamethod')",
                        "collectgarbage()",
                        "return coroutine.yield(a)",
                        "return a == b",
                        "return #tostring(a)",
                    ]);
                    format!("function(a, b) local _ = {r}; {action} end")
                }
            };
            fields.push(format!("{ev} = {value}"));
        }
        format!("{{{}}}", fields.join(", "))
    }

    fn statement(&mut self) {
        // The stress statements (24 and up) run until the step limit at
        // large sizes: rare, or most programs would be only that.
        let choice = if self.rng.below(200) == 0 {
            24 + self.rng.below(6)
        } else {
            self.rng.below(24)
        };
        match choice {
            0..=3 => {
                let n = self.name();
                let e = self.expr();
                self.line(&format!("local {n} = {e}"));
                self.locals.push(n);
            }
            4 if !self.locals.is_empty() => {
                let v = self.rng.pick(&self.locals).clone();
                let e = self.expr();
                self.line(&format!("{v} = {e}"));
            }
            5 if !self.locals.is_empty() => {
                let v = self.rng.pick(&self.locals).clone();
                let (k, e) = (self.atom(), self.expr());
                self.line(&format!("pcall(function() {v}[{k}] = {e} end)"));
            }
            6 => {
                let e = self.expr();
                self.line(&format!("print(pcall(function() return {e} end))"));
            }
            7 if self.depth < 5 => {
                let n = self.rng.pick(&["3", "10", "0", "-1", "100", "1e9"]).to_string();
                self.line(&format!("for i = 1, {n} do"));
                self.nested(3);
                self.line("end");
            }
            8 if self.depth < 5 => {
                let c = self.expr();
                self.line(&format!("if {c} then"));
                self.nested(2);
                self.line("else");
                self.nested(2);
                self.line("end");
            }
            9 if self.depth < 5 => {
                self.line("do local n = 0 while n < 5 do n = n + 1");
                self.nested(2);
                self.line("end end");
            }
            10 => {
                let n = self.name();
                { let text = format!("local {n} <close> = setmetatable({{}}, {})", self.metatable_with("__close")); self.line(&text) };
            }
            11 => {
                let mt = self.metatable_with("__gc");
                self.line(&format!("setmetatable({{}}, {mt})"));
            }
            12 => {
                let opt = self.rng.pick(&["'collect'", "'step', 1", "'step', 0", "'count'", "'incremental'", "'generational'", "'stop'", "'restart'", "'isrunning'", "'setpause', 100", "'setstepmul', 1000"]);
                self.line(&format!("collectgarbage({opt})"));
            }
            13 if self.depth < 5 => {
                let n = self.name();
                self.line(&format!("local {n} = coroutine.create(function(...)"));
                self.nested(3);
                { let text = format!("{} end)", self.yieldy()); self.line(&text) };
                self.line(&format!("print(coroutine.resume({n}, 1, 2))"));
                self.line(&format!("print(coroutine.resume({n}))"));
                self.line(&format!("print(coroutine.close({n}))"));
            }
            14 if self.depth < 5 => {
                self.line("print(pcall(function()");
                self.nested(3);
                { let text = format!("error({}) end))", self.atom()); self.line(&text) };
            }
            15 => {
                let mt = self.metatable();
                let e = self.expr();
                self.line(&format!("print(pcall(function() local o = setmetatable({{}}, {mt}) return o + {e}, o .. 'x', #o, o(1), o < o, -o, o.x, tostring(o) end))"));
            }
            16 => { let text = format!("print(pcall(string.rep, 'x', {}))", self.rng.pick(&["1e9", "2^40", "-1", "1e6", "1e7"])); self.line(&text) },
            17 => self.line("print(pcall(function() local function f(n) return f(n + 1) + 1 end return f(1) end))"),
            18 => { let text = format!("print(pcall(string.find, string.rep('a', {}), string.rep('a*', {}) .. 'b'))", self.rng.pick(&["20", "40", "1000"]), self.rng.pick(&["10", "20", "30"])); self.line(&text) },
            19 => self.line("do local t = {} for i = 1, 100000 do t[i] = {i} end end"),
            20 => { let text = format!("print(xpcall(function() {} end, function(m) return debug.traceback(m) end))", self.rng.pick(&["error('x')", "local x = nil + 1", "return 1"])); self.line(&text) },
            21 => self.line("goto skip ; ::skip::"),
            22 => {
                let n = self.name();
                self.line(&format!("local {n} = setmetatable({{}}, {{__mode = 'k'}}) {n}[{{}}] = 1 {n}[{n}] = {n} collectgarbage()"));
            }
            // Work that grows with its operands, at random sizes: each step
            // must stay bounded in time.
            24 => {
                let (size, times) = (self.size(), self.size());
                self.line(&format!(
                    "do local a, b = string.rep('x', {size}), string.rep('x', {size} - 1) .. 'x' \
                     local t = {{[a] = 1}} local n = 0 for i = 1, {times} do \
                     if a == b or a < b or t[b] then n = n + 1 end t[b] = i end end"
                ));
            }
            25 => {
                let size = self.size();
                self.line(&format!(
                    "print(pcall(function() local function g(n, ...) if n <= 0 then return select('#', ...) end \
                     return g(n - 1, n, ...) end return g({size}) end))"
                ));
            }
            26 => {
                let (depth, times) = (self.rng.pick(&["3", "100", "1999"]).to_string(), self.size());
                self.line(&format!(
                    "do local t, f = {{}}, function() return 1 end for i = 1, {depth} do \
                     t = setmetatable({{}}, {{__index = t, __newindex = t}}) f = setmetatable({{}}, {{__call = f}}) end \
                     for i = 1, {times} do local _ = t.x t.y = nil f(i) end end"
                ));
            }
            27 => {
                let (size, times) = (self.size(), self.size());
                self.line(&format!(
                    "do local t = {{}} for i = 1, {size} do t['k' .. i] = i end for i = 1, {size} - 1 do t['k' .. i] = nil end \
                     for i = 1, {times} do local _ = next(t) end end"
                ));
            }
            28 => {
                let (size, times) = (self.size(), self.size());
                let call = self.rng.pick(&[
                    "os.date(string.rep('%Y', SIZE))",
                    "string.format(string.rep('%%', SIZE))",
                    "string.pack(string.rep(' ', SIZE) .. 'b', 1)",
                    "tonumber(string.rep(' ', SIZE) .. '1')",
                    "load('return ' .. string.rep(' ', SIZE) .. '1')",
                    "utf8.len(string.rep('x', SIZE))",
                    "string.find(string.rep('a', SIZE), string.rep('a', SIZE // 100 + 1) .. 'b', 1, true)",
                ]).replace("SIZE", &size);
                self.line(&format!("do local n = 0 for i = 1, {times} do local _ = {call} end end"));
            }
            29 => {
                let size = self.size();
                self.line(&format!(
                    "print(pcall(function() local function nest(n) if n <= 0 then return debug.traceback('x') end \
                     return select(2, pcall(nest, n - 1)) end return #nest({size}) end))"
                ));
            }
            _ => {
                let e = self.expr();
                self.line(&format!("local _ = {e}"));
            }
        }
    }

    /// A size or count for the stress statements: small to huge.
    fn size(&mut self) -> String {
        self.rng.pick(&["2", "100", "10000", "1000000"]).to_string()
    }

    fn metatable_with(&mut self, event: &str) -> String {
        let action = self
            .rng
            .pick(&["", "error('in ", "collectgarbage()", "x = (x or 0) + 1"])
            .to_string();
        let action = if action.starts_with("error") {
            format!("{action}{event}')")
        } else {
            action
        };
        format!("{{{event} = function(o, e) {action} end}}")
    }

    fn nested(&mut self, max: usize) {
        self.depth += 1;
        let saved = self.locals.len();
        for _ in 0..1 + self.rng.below(max) {
            self.statement();
        }
        self.locals.truncate(saved);
        self.depth -= 1;
    }

    fn block(&mut self, max: usize) -> String {
        let saved = std::mem::take(&mut self.out);
        let depth = self.depth;
        self.depth = 0;
        self.nested(max);
        self.depth = depth;
        let body = std::mem::replace(&mut self.out, saved);
        body.replace('\n', " ")
    }

    /// A program for the `run` target.
    pub fn chaos(mut self, statements: usize) -> String {
        for _ in 0..statements {
            self.statement();
        }
        self.out
    }
}

/// Printing that two engines agree on: numbers by their type and exact
/// digits, strings quoted, no addresses.
const SHOW: &str = r##"local function show(...)
  local out = {}
  for i = 1, select("#", ...) do
    local v = select(i, ...)
    local t = type(v)
    if t == "number" then
      if v ~= v then out[i] = "nan"
      elseif math.type(v) == "integer" then out[i] = string.format("%d", v)
      else out[i] = string.format("%.17g", v) .. "f" end
    elseif t == "string" then out[i] = string.format("%q", v)
    elseif t == "boolean" or t == "nil" then out[i] = tostring(v)
    else out[i] = t end
  end
  print(table.concat(out, " "))
end
local function try(f) show(pcall(f)) end
"##;
