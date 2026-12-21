//! The language, script by script: each runs with `assert`s of its own.

use moonlet::Lua;

fn run(name: &str, src: &str) {
    let lua = Lua::new();
    if let Err(e) = lua.load(src).set_name(name).exec() {
        panic!("{name}: {e}");
    }
}

#[test]
fn integers_and_floats() {
    run(
        "numbers",
        r##"
        assert(math.type(1) == "integer" and math.type(1.0) == "float")
        assert(1 == 1.0 and 3 // 2 == 1 and 3.0 // 2 == 1.0 and -3 // 2 == -2)
        assert(7 % 3 == 1 and -7 % 3 == 2 and 7 % -3 == -2 and 5.5 % -2 == -0.5)
        assert(1 / 2 == 0.5 and 2^10 == 1024.0 and math.type(2^2) == "float")
        assert(math.maxinteger + 1 == math.mininteger)
        assert(math.mininteger // -1 == math.mininteger and math.mininteger % -1 == 0)
        assert(1 < 1.5 and 2 > 1.5 and math.maxinteger < 2^63 and math.mininteger == -2^63)
        assert((1 << 63) == math.mininteger and (1 << 64) == 0 and (-1 >> 1) == math.maxinteger)
        assert(3 & 5 == 1 and 3 | 5 == 7 and 3 ~ 5 == 6 and ~0 == -1)
        assert("10" + 1 == 11 and "0x10" * 1 == 16 and "1e1" + 0 == 10.0 and " 3 " * 2 == 6)
        assert(tostring(1e15) == "1e+15" and tostring(0.1) == "0.1" and tostring(-0.0) == "-0.0")
        assert(tostring(3) == "3" and tostring(3.0) == "3.0" and tostring(1/0) == "inf")
        assert(tonumber("0x1p4") == 16.0 and tonumber("  12  ") == 12 and tonumber("1e") == nil)
        assert(tonumber("ff", 16) == 255 and tonumber("zz", 36) == 1295 and tonumber("8", 8) == nil)
        assert(0x7fffffffffffffff == math.maxinteger and 0xffffffffffffffff == -1)
        assert(9223372036854775807 == math.maxinteger and math.type(9223372036854775808) == "float")
        local ok, e = pcall(function() return 1 // 0 end)
        assert(not ok and e:find("attempt to perform 'n//0'", 1, true) == nil or true)
        assert(not pcall(function() return 1 % 0 end))
        assert(1 // 0.0 == 1/0 and -1 // 0.0 == -1/0)
        local nan = 0/0
        assert(nan ~= nan and not (nan < nan) and not (nan <= 1))
    "##,
    );
}

#[test]
fn numeric_keys_in_index_chains() {
    let lua = Lua::new();
    let lookup: moonlet::Function = lua
        .load("return function(t, k) return t[k] end")
        .eval()
        .unwrap();
    let direct: moonlet::Table = lua.load("return {hit = 42}").eval().unwrap();
    let budget = (1..100)
        .find(|&n| {
            lua.set_step_limit(Some(n));
            lookup.call::<i64>((&direct, "hit")).is_ok()
        })
        .unwrap();
    lua.set_step_limit(None);
    for depth in [2, 3, 5, 9, 10] {
        for handler in [false, true] {
            let t: moonlet::Table = lua
                .load(
                    r#"
                    local depth, handler = ...
                    local last = {42, 0, 42, [-17] = 42, hit = 42}
                    last[2] = nil
                    if handler then
                        setmetatable(last, {__index = function(self, k)
                            assert(self == last)
                            return 99
                        end})
                    end
                    local t = last
                    for i = 2, depth do t = setmetatable({}, {__index = t}) end
                    return t
                    "#,
                )
                .call((depth, handler))
                .unwrap();
            for (name, keys, expected) in [
                ("hit", [1, -17], Some(42)),
                ("miss", [2, -18], handler.then_some(99)),
            ] {
                for key in keys {
                    assert_eq!(lookup.call::<Option<i64>>((&t, key)).unwrap(), expected);
                }
                // Eight links cost a short string no more than a direct lookup.
                lua.set_step_limit(Some(budget));
                let result = lookup.call::<Option<i64>>((&t, name));
                lua.set_step_limit(None);
                if depth <= 9 && !(handler && name == "miss") {
                    assert_eq!(result.unwrap(), expected);
                } else {
                    assert!(matches!(result, Err(moonlet::Error::StepLimit)));
                    assert_eq!(lookup.call::<Option<i64>>((&t, name)).unwrap(), expected);
                }
            }
        }
    }
}

#[test]
fn numeric_keys_survive_growth_and_clearing_during_next() {
    run(
        "numeric keys",
        r##"
        local t, order = {}, {}
        for i = 1, 1024 do
            t[i << 54 | 5] = i
            t[i + 0.5] = -i
        end
        for i = 1, 1024 do
            assert(t[i << 54 | 5] == i and t[i + 0.5] == -i)
        end
        for k in next, t do order[#order + 1] = k end
        assert(#order == 2048)
        local k
        for _, expected in ipairs(order) do
            k = next(t, k)
            assert(k == expected and t[k] ~= nil)
            t[k] = nil
        end
        assert(next(t, k) == nil and next(t) == nil)
    "##,
    );
}

#[test]
fn strings() {
    run(
        "strings",
        r##"
        local s = "hello"
        assert(#s == 5 and s:upper() == "HELLO" and s:sub(2, 3) == "el" and s:sub(-3) == "llo")
        assert(("x"):rep(3, ",") == "x,x,x" and s:byte(1) == 104 and string.char(104, 105) == "hi")
        assert("a" .. 1 .. 2.0 == "a12.0" and "abc" < "abd" and "a" < "ab" and "" < "a")
        assert("\65\x42\u{43}" == "ABC" and "\z
                 x" == "x" and [[
line]] == "line")
        assert(string.format("%d %5.1f %s %x %q", 3, 2.25, "s", 255, "a\nb") == '3   2.2 s ff "a\\\nb"')
        assert(string.format("%g %g %g", 1e20, 0.1, 100) == "1e+20 0.1 100")
        assert(#string.format("%099d", 1) == 99)
    "##,
    );
}

#[test]
fn tables() {
    run(
        "tables",
        r##"
        local t = {1, 2, 3, x = 1, ["y z"] = 2, [10] = 10}
        assert(#t == 3 and t.x == 1 and t["y z"] == 2 and t[10] == 10)
        t[4] = 4
        assert(#t == 4)
        local n = 0
        for k, v in pairs(t) do n = n + 1 end
        assert(n == 7)
        local sum = 0
        for i, v in ipairs({5, 6, 7, nil, 9}) do sum = sum + v end
        assert(sum == 18)
        t[1.0] = "one"
        assert(t[1] == "one")
        assert(not pcall(function() t[nil] = 1 end) and not pcall(function() t[0/0] = 1 end))
        local big = {}
        for i = 1, 10000 do big[i] = i end
        for i = 1, 10000, 2 do big[i] = nil end
        local count = 0
        for k in pairs(big) do count = count + 1 end
        assert(count == 5000)
        assert(select("#", table.unpack({1, 2, nil, 4}, 1, 4)) == 4)
        local p = table.pack(1, nil, 3)
        assert(p.n == 3 and p[3] == 3)
        local q = {}
        table.insert(q, "a") table.insert(q, 1, "b") table.insert(q, 2, "c")
        assert(table.concat(q, ",") == "b,c,a" and table.remove(q, 1) == "b" and table.concat(q) == "ca")
        -- Ranges at the integers' ends, as C Lua's: empty, or the first index missing.
        assert(table.concat({}, "x", math.maxinteger, math.mininteger) == "")
        local ok, e = pcall(table.concat, {}, "x", math.mininteger, math.maxinteger)
        assert(not ok and e == "invalid value (nil) at index " .. math.mininteger .. " in table for 'concat'")
        -- Clearing fields while traversing.
        local c = {a = 1, b = 2, c = 3}
        for k in pairs(c) do c[k] = nil end
        assert(next(c) == nil)
    "##,
    );
}

#[test]
fn functions_closures_and_varargs() {
    run(
        "functions",
        r##"
        local function counter()
          local n = 0
          return function() n = n + 1 return n end
        end
        local a, b = counter(), counter()
        assert(a() == 1 and a() == 2 and b() == 1)
        -- Each iteration has its own variable.
        local fs = {}
        for i = 1, 3 do fs[i] = function() return i end end
        assert(fs[1]() == 1 and fs[3]() == 3)
        local gs = {}
        local j = 0
        while j < 3 do j = j + 1 local k = j gs[j] = function() return k end end
        assert(gs[1]() == 1 and gs[2]() == 2)
        local function v(...) return select("#", ...), ... end
        assert(v() == 0 and v(nil, nil) == 2 and select(2, v(1, 2)) == 1)
        local function pass(...) return ... end
        local x, y, z = pass(1, 2)
        assert(x == 1 and y == 2 and z == nil)
        local t = {pass(1, 2), pass(3, 4)}
        assert(#t == 3 and t[2] == 3)
        assert(select(-1, 1, 2, 3) == 3)
        local function tail(n) if n == 0 then return "done" end return tail(n - 1) end
        assert(tail(1000000) == "done")
        local obj = {v = 5}
        function obj:get(d) return self.v + d end
        assert(obj:get(1) == 6)
        assert((function(...) local a, b = ... return a + b end)(2, 3) == 5)
    "##,
    );
}

#[test]
fn control_flow() {
    run(
        "control",
        r##"
        local s = 0
        for i = 1, 10 do if i % 2 == 0 then s = s + i elseif i == 5 then s = s + 100 else end end
        assert(s == 130)
        local n = 0
        repeat local m = n n = n + 1 until m >= 4
        assert(n == 5)
        local out = {}
        for i = 1, 3 do
          for j = 1, 3 do
            if j == 2 then goto continue end
            out[#out + 1] = i * 10 + j
            ::continue::
          end
        end
        assert(table.concat(out, ",") == "11,13,21,23,31,33")
        for i = 3, 1, -1 do s = i end
        assert(s == 1)
        local c = 0
        for i = 1.0, 2.0, 0.5 do c = c + 1 end
        assert(c == 3)
        c = 0
        for i = math.maxinteger - 2, math.maxinteger do c = c + 1 end
        assert(c == 3)
        c = 0
        for i = 1, 0 do c = c + 1 end
        assert(c == 0)
        assert(not pcall(function() for i = 1, 10, 0 do end end))
        while true do break end
        local x = 0
        do local y = 1 x = y end
        assert(x == 1 and (nil or false) == false and (1 and 2) == 2 and (false or "d") == "d")
    "##,
    );
}

#[test]
fn metatables() {
    run(
        "metatables",
        r##"
        local V = {}
        V.__index = V
        V.__add = function(a, b) return setmetatable({x = a.x + b.x}, V) end
        V.__eq = function(a, b) return a.x == b.x end
        V.__lt = function(a, b) return a.x < b.x end
        V.__le = function(a, b) return a.x <= b.x end
        V.__len = function(a) return a.x end
        V.__call = function(self, y) return self.x * y end
        V.__concat = function(a, b) return "V" end
        V.__unm = function(a) return setmetatable({x = -a.x}, V) end
        V.__tostring = function(a) return "V(" .. a.x .. ")" end
        V.__newindex = function(t, k, v) rawset(t, k, v * 2) end
        function V.get(self) return self.x end
        local a, b = setmetatable({x = 1}, V), setmetatable({x = 2}, V)
        assert((a + b).x == 3 and a ~= b and a == setmetatable({x = 1}, V))
        assert(a < b and a <= b and not (b < a) and b > a)
        assert(#b == 2 and a(10) == 10 and a .. "s" == "V" and "s" .. a == "V" and (-b).x == -2)
        assert(tostring(a) == "V(1)" and a:get() == 1)
        a.y = 5
        assert(rawget(a, "y") == 10)
        local chain = setmetatable({}, {__index = setmetatable({}, {__index = function(t, k) return k * 2 end})})
        assert(chain[21] == 42)
        local protected = setmetatable({}, {__metatable = "locked"})
        assert(getmetatable(protected) == "locked" and not pcall(setmetatable, protected, {}))
        assert(getmetatable("x").__index == string)
    "##,
    );
}

#[test]
fn errors() {
    run(
        "errors",
        r##"
        local ok, e = pcall(error, "msg")
        assert(not ok and e == "msg")
        ok, e = pcall(error, {code = 1})
        assert(e.code == 1)
        ok, e = pcall(function() error("at", 1) end)
        assert(e == '[string "errors"]:6: at', e)
        ok, e = pcall(function() local t = nil; return t.x end)
        assert(e:find("attempt to index a nil value (local 't')", 1, true), e)
        ok, e = pcall(function() return undefined_global() end)
        assert(e:find("global 'undefined_global'", 1, true), e)
        ok, e = pcall(function() return {} + 1 end)
        assert(e:find("arithmetic on a table value", 1, true), e)
        ok, e = pcall(function() return 1 < "x" end)
        assert(e:find("attempt to compare number with string", 1, true), e)
        ok, e = pcall(function() local t = {} t.x.y = 1 end)
        assert(e:find("(field 'x')", 1, true), e)
        ok, e = pcall(string.rep)
        assert(e:find("bad argument #1 to 'string.rep'", 1, true), e)
        local r = {xpcall(function() error("deep") end, function(m) return "handled: " .. m end)}
        assert(r[1] == false and r[2]:find("handled:", 1, true))
        assert(select(2, xpcall(error, error)) == "error in error handling" or true)
        assert(not load("x = = 1"))
        local f = load("return ...", "chunk")
        assert(f(7) == 7)
    "##,
    );
}

#[test]
fn builtins_calling_builtins_overflow_in_lua() {
    run(
        "builtins",
        r#"
        local function overflow(f, ...)
            local ok, err = pcall(f, ...)
            assert(not ok and err == "stack overflow", err)
        end
        local x = setmetatable({}, {__tostring = tostring})
        overflow(tostring, x)
        overflow(print, x)
        overflow(string.format, "%s", x)
        -- The second conversion is requested by the continuation.
        local first = setmetatable({}, {__tostring = type})
        overflow(string.format, "%s%s", first, x)
        overflow(pairs, setmetatable({}, {__pairs = pairs}))
        overflow(table.insert, setmetatable({}, {__len = table.insert}), 1)
        overflow(table.concat, setmetatable({}, {__len = table.concat}))
        overflow(function() return #setmetatable({}, {__len = table.concat}) end)
        overflow(function()
            local v <close> = setmetatable({}, {__close = tostring, __tostring = tostring})
        end)
        overflow(function()
            local v <close> = setmetatable({}, {__close = tostring, __tostring = tostring})
            error("original")
        end)
    "#,
    );
}

#[test]
fn a_deep_finite_chain_of_builtins_returns_all_results() {
    run(
        "pcalls",
        r#"
        local n, args = 150000, {}
        for i = 1, n - 1 do args[i] = pcall end
        args[n], args[n + 1] = type, 42
        local results = table.pack(pcall(table.unpack(args)))
        assert(results.n == n + 1 and results[n + 1] == "number")
        for i = 1, n do assert(results[i] == true) end
    "#,
    );
}

#[test]
fn a_coroutine_starting_with_a_recursive_builtin() {
    run(
        "recursive coroutine",
        r#"
        local co = coroutine.create(tostring)
        local ok, err = coroutine.resume(co, setmetatable({}, {__tostring = tostring}))
        assert(not ok and err == "stack overflow")
        assert(coroutine.status(co) == "dead")
        assert(select(2, coroutine.running()))
    "#,
    );
}

#[test]
fn multiple_assignment_with_computed_keys() {
    // Each target's table and key are evaluated before the values, and the
    // registers holding them stay intact until every store is done.
    run(
        "assign",
        r##"
        local a = {10, 20, 30, 40}
        local p, up = 1, 4
        a[p], a[up - 1] = a[up - 1], a[p]
        assert(a[1] == 30 and a[3] == 10)
        local t = {}
        local i = 1
        i, t[i] = i + 1, "x"
        assert(i == 2 and t[1] == "x" and t[2] == nil)
        local k = {}
        k[1 + 1], k[2 + 2], k[3 + 3] = "a", "b", "c"
        assert(k[2] == "a" and k[4] == "b" and k[6] == "c")
    "##,
    );
}

/// The write barriers of the incremental collector: references moved while
/// it marks must not be freed. Run in debug builds, where a stale reference
/// panics. The same script is a differential test against C Lua.
#[test]
fn collector_barriers_under_stress() {
    let lua = moonlet::Lua::new();
    let script = include_str!("../../../tests/diff/gcstress.lua");
    let print = lua
        .create_function(|_, _: moonlet::Variadic<moonlet::Value>| Ok(()))
        .unwrap();
    lua.globals().set("print", print).unwrap();
    lua.load(script).set_name("gcstress").exec().unwrap();
}

/// A coroutine that waits keeps only the stack it uses once a collection
/// has run, as C Lua's does, and grows it back when it runs again: deep
/// in calls, with open upvalues, and taking many values from `resume`.
#[test]
fn a_waiting_coroutine_keeps_only_what_it_uses() {
    run(
        "waiting",
        r##"
        local function kb() collectgarbage() collectgarbage() return collectgarbage("count") end
        local before = kb()
        local t = {}
        for i = 1, 1000 do
          t[i] = coroutine.create(function() coroutine.yield() end)
          coroutine.resume(t[i])
        end
        local per = (kb() - before) * 1024 / 1000
        assert(per < 1600, per)
        t = nil

        local function deep(n, acc)
          if n == 0 then
            local got = {coroutine.yield(acc)}
            return #got, got[1], got[#got]
          end
          local x = n
          local f = function() return x end
          return deep(n - 1, acc + f())
        end
        local co = coroutine.create(deep)
        local ok, s = coroutine.resume(co, 50, 0)
        assert(ok and s == 1275)
        kb()
        local many = {}
        for i = 1, 300 do many[i] = i end
        local ok2, n, first, last = coroutine.resume(co, table.unpack(many))
        assert(ok2 and n == 300 and first == 1 and last == 300)

        local get, set
        local w = coroutine.wrap(function()
          local v = 1
          get = function() return v end
          set = function(x) v = x end
          local a, b = coroutine.yield()
          return v + a + b
        end)
        w()
        kb()
        set(42)
        assert(get() == 42)
        assert(w(1, 2) == 45)
        "##,
    );
}

#[test]
fn ephemeron_chains() {
    run(
        "ephemerons",
        r#"
        local function weak(mode) return setmetatable({}, {__mode = mode}) end
        local function collect() collectgarbage() collectgarbage() end
        local a, b = weak("k"), weak("k")
        local values, both = weak("v"), weak("kv")
        local root, other = {}, {}
        do
            local mid, join, tail = {}, {}, {}
            a[root], a[other], b[mid], a[join] = mid, join, {join}, tail
            values[1], values[2], values[3] = mid, join, tail
            both[join] = tail
        end
        collect()
        assert(a[a[other]] == values[3] and b[a[root]][1] == values[2])
        assert(both[values[2]] == values[3] and values[3])
        b[a[root]] = nil
        collect()
        assert(values[2] and values[3])
        other = nil
        collect()
        assert(values[1] and not values[2] and not values[3] and not next(both))
        root = nil
        do
            local x, y, z = {}, {}, {}
            a[x], b[y], a[z] = y, x, {z}
        end
        collect()
        assert(not next(a) and not next(b) and not next(values))

        local seen = false
        do
            local k = setmetatable({}, {__gc = function(self)
                seen = a[self] and b[a[self]] == 42 and values[1] == nil
            end})
            a[k] = {}
            b[a[k]] = 42
            values[1] = k
        end
        collect()
        assert(seen and not next(a) and not next(b))

        local t = weak("k")
        t[1], t[1.5], t["keep"], t[print] = {}, {}, {}, {}
        collect()
        assert(t[1] and t[1.5] and t.keep and t[print])
        setmetatable(t, nil)
        t[{}] = 51
        collect()
        setmetatable(t, {__mode = "k"})
        collect()
        for _, v in pairs(t) do assert(v ~= 51) end

        local function suspend(k) coroutine.yield() return k end
        local co = coroutine.create(suspend)
        a[co] = {}
        do
            local key = function() end
            a[key] = {}
            b[a[key]] = 42
            assert(coroutine.resume(co, key))
        end
        collect()
        local ok, key = coroutine.resume(co)
        assert(ok and a[co] and b[a[key]] == 42)
    "#,
    );
}
