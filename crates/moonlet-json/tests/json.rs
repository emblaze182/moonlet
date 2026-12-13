//! What the comparison scripts in tests/json cannot check: where
//! moonlet-json differs from lua-cjson by decision, and its limits.

use moonlet::{Error, Function, Lua, MultiValue, Value};
use std::time::{Duration, Instant};

/// A state with both modules, as `json` and `safe`.
fn state() -> Lua {
    let lua = Lua::new();
    let modules = moonlet_json::open(&lua).expect("open");
    lua.globals().set("json", modules.json).expect("json");
    lua.globals().set("safe", modules.safe).expect("safe");
    lua
}

fn decode(lua: &Lua, text: &str) -> Value {
    let decode: moonlet::Function = lua.load("return json.decode").eval().expect("decode");
    decode.call(text).expect("decoded")
}

/// Integers beyond 64 bits are read as floats, as Lua's `tonumber` reads
/// them, where lua-cjson cuts them to `math.maxinteger` or
/// `math.mininteger`; the limits themselves stay integers.
#[test]
fn integers_beyond_64_bits_are_floats() {
    let lua = state();
    let huge = format!("1{}", "0".repeat(400));
    for (text, want) in [
        ("9223372036854775808", 9223372036854775808.0),
        ("-9223372036854775809", -9223372036854775809.0),
        ("100000000000000000000", 1e20),
        ("[18446744073709551616]", 18446744073709551616.0),
        (huge.as_str(), f64::INFINITY),
    ] {
        let v = decode(&lua, text);
        let got = match &v {
            Value::Table(t) => t.raw_get(1).expect("item"),
            v => v.clone(),
        };
        assert!(
            matches!(got, Value::Number(x) if x == want),
            "{text}: {got:?}"
        );
    }
    assert!(matches!(
        decode(&lua, "9223372036854775807"),
        Value::Integer(i64::MAX)
    ));
    assert!(matches!(
        decode(&lua, "-9223372036854775808"),
        Value::Integer(i64::MIN)
    ));
}

/// `null` and `empty_array` are function values of their own, where
/// lua-cjson's are light userdata: a call is an error at the caller's
/// position, and both modules share them, with the two metatables.
#[test]
fn null_and_empty_array_are_shared_functions_that_refuse_a_call() {
    let lua = state();
    let (kind, null, empty): (String, String, String) = lua
        .load(
            "local _, null = pcall(function ()\n  json.null()\nend)\n\
             local _, empty = pcall(function ()\n  json.empty_array()\nend)\n\
             return type(json.null), null, empty",
        )
        .set_name("=t")
        .eval()
        .expect("eval");
    assert_eq!(kind, "function");
    assert_eq!(null, "t:2: attempt to call json.null");
    assert_eq!(empty, "t:5: attempt to call json.empty_array");
    let shared: bool = lua
        .load(
            "return json.decode('null') == json.null and safe.null == json.null \
             and safe.empty_array == json.empty_array and safe.array_mt == json.array_mt \
             and safe.empty_array_mt == json.empty_array_mt and json.array_mt ~= json.empty_array_mt",
        )
        .eval()
        .expect("eval");
    assert!(shared);
}

/// A number given to `decode` is read as its text, as Lua writes it.
#[test]
fn a_number_is_decoded_from_its_text() {
    let lua = state();
    let (a, b, c): (f64, String, i64) = lua
        .load("return json.decode(1.5), math.type(json.decode(2.0)), json.decode(7)")
        .eval()
        .expect("eval");
    assert_eq!((a, b.as_str(), c), (1.5, "float", 7));
}

/// `json.safe` reports a wrong count of arguments to `encode` and `decode`
/// as it reports their other errors, where `cjson.safe` raises it: none,
/// or one too many, as `gsub` returns; `json` raises it as lua-cjson does.
#[test]
fn the_safe_module_reports_a_wrong_count_of_arguments() {
    let lua = state();
    let (e, d, two, gsub): (String, String, String, String) = lua
        .load(
            "local function report(f, ...) local v, m = f(...) assert(v == nil) return m end\n\
             return report(safe.encode), report(safe.decode), report(safe.encode, 1, 2),\n\
             report(safe.decode, ('[1]'):gsub('1', '2'))",
        )
        .eval()
        .expect("eval");
    let want = "bad argument #1 to '?' (expected 1 argument)";
    assert_eq!(
        (e.as_str(), d.as_str(), two.as_str(), gsub.as_str()),
        (want, want, want, want)
    );
    let raised: String = lua
        .load("return select(2, pcall(function () return json.decode() end))")
        .set_name("=t")
        .eval()
        .expect("eval");
    assert_eq!(
        raised,
        "t:1: bad argument #1 to 'decode' (expected 1 argument)"
    );
}

/// Put among the loaded modules, as `require` puts them, the functions
/// are named there when their caller gives no name, as lua-cjson's are in
/// C Lua; a module `new()` makes is not among them.
#[test]
fn loaded_modules_name_their_functions() {
    let lua = Lua::new();
    let modules = moonlet_json::open(&lua).expect("open");
    let loaded = lua.loaded().expect("loaded");
    loaded.set("json", &modules.json).expect("json");
    loaded.set("json.safe", &modules.safe).expect("json.safe");
    let (d, s, n): (String, String, String) = lua
        .load(
            "local json, safe = ...\n\
             return select(2, pcall(json.decode)), select(2, pcall(safe.encode_sort_keys, 'x')),\n\
             select(2, pcall(json.new().decode))",
        )
        .call((&modules.json, &modules.safe))
        .expect("call");
    assert_eq!(d, "bad argument #1 to 'json.decode' (expected 1 argument)");
    assert_eq!(
        s,
        "bad argument #1 to 'json.safe.encode_sort_keys' (invalid option 'x')"
    );
    assert_eq!(n, "bad argument #1 to '?' (expected 1 argument)");
}

/// A long decode is charged as it goes: the step limit ends it.
#[test]
fn the_step_limit_stops_a_long_decode() {
    let lua = state();
    lua.set_step_limit(Some(20_000));
    let e = lua
        .load("local s = '[' .. string.rep('1,', 200000) .. '1]' json.decode(s)")
        .exec()
        .unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e}");
}

/// The step limit is never reported: it ends a script through `json.safe`
/// as through `json`.
#[test]
fn the_step_limit_raises_through_the_safe_module() {
    let lua = state();
    lua.set_step_limit(Some(20_000));
    let e = lua
        .load("local s = '[' .. string.rep('1,', 200000) .. '1]' return safe.decode(s)")
        .exec()
        .unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e}");
}

/// `json.safe` reports a memory error as `nil` and the message, as `pcall`
/// would catch it, and the state goes on.
#[test]
fn the_safe_module_reports_a_memory_error() {
    let lua = state();
    lua.set_memory_limit(4 << 20).expect("limit");
    let (v, m): (Value, String) = lua
        .load("local s = '[' .. string.rep('[1,2,3],', 100000) .. '1]' return safe.decode(s)")
        .eval()
        .expect("eval");
    assert!(v.is_nil(), "{v:?}");
    assert_eq!(m, "not enough memory");
    let n: i64 = lua
        .load("return safe.decode('[1,2]')[2]")
        .eval()
        .expect("eval");
    assert_eq!(n, 2);
}

/// Decoded tables count against the memory limit; past it, the error is
/// "not enough memory", which a script may catch, and the state goes on.
#[test]
fn the_memory_limit_stops_a_large_decode() {
    let lua = state();
    lua.set_memory_limit(4 << 20).expect("limit");
    let (ok, e): (bool, String) = lua
        .load(
            "local s = '[' .. string.rep('[1,2,3],', 100000) .. '1]' return pcall(json.decode, s)",
        )
        .eval()
        .expect("eval");
    assert_eq!((ok, e.as_str()), (false, "not enough memory"));
    let n: i64 = lua
        .load("return json.decode('[1,2]')[2]")
        .eval()
        .expect("eval");
    assert_eq!(n, 2);
}

/// A table whose `__len` says it is huge is written element by element:
/// the step limit ends it, as the memory limit does, which a script may
/// catch.
#[test]
fn the_limits_stop_a_huge_length() {
    const HUGE: &str = "setmetatable({}, {__len = function () return 1 << 40 end})";
    let lua = state();
    lua.set_step_limit(Some(100_000));
    let e = lua.load(format!("json.encode({HUGE})")).exec().unwrap_err();
    assert!(matches!(e, Error::StepLimit), "{e}");
    let lua = state();
    lua.set_memory_limit(4 << 20).expect("limit");
    let (ok, e): (bool, String) = lua
        .load(format!("return pcall(json.encode, {HUGE})"))
        .eval()
        .expect("eval");
    assert_eq!((ok, e.as_str()), (false, "not enough memory"));
    let text: String = lua.load("return json.encode({1})").eval().expect("eval");
    assert_eq!(text, "[1]");
}

/// lua-cjson's output is corrupted when `encode` runs inside a `__len` of
/// the value being encoded, as its buffer is shared; here each call writes
/// its own text. A setting changed meanwhile waits for the next call.
#[test]
fn an_encode_inside_len_writes_its_own_text() {
    let lua = state();
    let (outer, inner, sorted): (String, String, String) = lua
        .load(
            r#"
            local inner
            local t = setmetatable({}, {__len = function ()
              inner = json.encode({b = 1, a = {2, 3}})
              json.encode_sort_keys(true)
              return 1
            end})
            local outer = json.encode({x = {t}, y = {1}})
            return outer, inner, json.encode({y = 1, x = 2})
            "#,
        )
        .eval()
        .expect("eval");
    let (a, b) = (r#"{"x":[[null]],"y":[1]}"#, r#"{"y":[1],"x":[[null]]}"#);
    assert!(outer == a || outer == b, "{outer}");
    let (a, b) = (r#"{"b":1,"a":[2,3]}"#, r#"{"a":[2,3],"b":1}"#);
    assert!(inner == a || inner == b, "{inner}");
    assert_eq!(sorted, r#"{"x":2,"y":1}"#);
}

/// A `__len` that is a table calling itself through `__call` is stopped as
/// the engine stops such a call. (C Lua 5.4.6 calls it forever, so this is
/// not compared.)
#[test]
fn a_call_chain_that_loops_is_an_error() {
    let lua = state();
    let (ok, e): (bool, String) = lua
        .load(
            "local t = setmetatable({}, {}) getmetatable(t).__call = t
             return pcall(json.encode, setmetatable({}, {__len = t}))",
        )
        .eval()
        .expect("eval");
    assert_eq!(
        (ok, e.as_str()),
        (false, "'__call' chain too long; possible loop")
    );
}

/// An object written again keeps the classes of the tables inside it, and
/// finds each at once when the new walk reaches it: a long walk first, over
/// tables that are not kept, costs no more for a deep chain of kept ones.
#[test]
fn kept_classes_are_found_at_once() {
    let lua = state();
    let setup: Function = lua
        .load(
            r#"
            local depth = ...
            local j = json.new()
            j.encode_sort_keys(true)
            local big = {}
            for i = 1, 20000 do big[i] = {} end
            local chain = {}
            local c = chain
            for _ = 1, depth do local n = {} c[1] = n c = n end
            c[1] = print
            return function () return pcall(j.encode, {chain, ["!"] = big}) end
            "#,
        )
        .into_function()
        .expect("setup");
    let time = |depth: i64| -> Duration {
        let encode: Function = setup.call(depth).expect("encode");
        (0..3)
            .map(|_| {
                let start = Instant::now();
                let _ = encode.call::<MultiValue>(()).expect("call");
                start.elapsed()
            })
            .min()
            .expect("runs")
    };
    let (shallow, deep) = (time(0), time(990));
    assert!(deep < shallow * 3, "{shallow:?} against {deep:?}");
}

/// A whole-number key counts as an index however large, `math.huge`
/// included, as in lua-cjson built for ARM. Built for x86-64, lua-cjson
/// takes keys from 2^31 up as other keys, and their table as an object,
/// so the comparison scripts leave such keys out. moonlet-json gives the
/// ARM result on every machine.
#[test]
fn large_whole_number_keys_are_indexes_as_on_arm() {
    let lua = state();
    let sparse = "Cannot serialise table: excessively sparse array";
    for (value, want) in [
        ("{[2^53] = 1}", sparse),
        ("{[math.maxinteger] = 1}", sparse),
        ("{[math.huge] = 1}", sparse),
        ("{1, 2, [2^31] = 1}", sparse),
        ("{a = {1, [2^32] = 2}}", sparse),
        (
            "setmetatable({1, 2, [2^31] = 1}, json.empty_array_mt)",
            sparse,
        ),
        ("{1, 2, 3, [2^31 - 1 + 0.0] = 1}", sparse),
        ("{[2^31 - 0.5] = 1}", r#"{"2147483647.5":1}"#),
        ("{[-2^31] = 1}", r#"{"-2147483648":1}"#),
    ] {
        let got: String = lua
            .load(format!("local _, r = pcall(json.encode, {value}) return r"))
            .eval()
            .expect("encoded");
        assert!(got.ends_with(want), "{value}: {got}");
    }
    // Converted, or among other keys, such a key is an object's.
    let got: String = lua
        .load(
            "local m = json.new() m.encode_sparse_array(true)
             local s = json.new() s.encode_sort_keys(true)
             return m.encode{[2^31] = 1} .. ' ' .. s.encode{[2^31] = 1, [5] = 2, b = 3}",
        )
        .eval()
        .expect("encoded");
    assert_eq!(got, r#"{"2147483648":1} {"2147483648":1,"5":2,"b":3}"#);
}
