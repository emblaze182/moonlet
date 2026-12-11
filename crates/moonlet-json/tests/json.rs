//! What the comparison scripts in tests/json cannot check: where
//! moonlet-json differs from lua-cjson by decision, and its limits.

use moonlet::{Error, Lua, Value};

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
