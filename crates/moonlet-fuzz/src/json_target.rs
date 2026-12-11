//! The `json` target: the input's bytes as a JSON text, decoded by both
//! modules of moonlet-json and encoded again, and as steps that build a
//! value to encode, under a memory and a step limit. A text `encode`
//! writes must decode, and an indent may add only spaces and new lines.

use crate::rng::Rng;
use moonlet::{Error, Function, Lua, LuaOptions, MultiValue, StdLib, Table, Value};

/// Values that read as JSON, lenient numbers among them.
const SCALARS: &[&[u8]] = &[
    b"0",
    b"-1",
    b"42",
    b"1.5",
    b"-2.5e-3",
    b"1E+400",
    b"-0",
    b"1e-400",
    b"0x1p3",
    b"0x.8",
    b"nan",
    b"-Infinity",
    b"+1",
    b"007",
    b"9223372036854775807",
    b"123456789012345678901",
    b"true",
    b"false",
    b"null",
    b"\"\"",
    b"\"a\"",
    b"\"\\u00e9\"",
    b"\"\\ud83d\\ude00\"",
    b"\"\\n\\t\\/\\\"\"",
    b"\"\\u0000\"",
    b"\"[ ]{ },: \\\\\"",
    b"\"\xff\"",
];

/// Pieces that do not, alone.
const JUNK: &[&[u8]] = &[
    b"[",
    b"]",
    b"{",
    b"}",
    b",",
    b":",
    b"\"",
    b"\\",
    b"\"\\ud83d\"",
    b"\"\\x\"",
    b"\"\\u12",
    b"0x",
    b"tru",
    b"e",
    b".",
    b"x",
    b"/*",
    b"*/",
    b"//",
    b" ",
    b"\n",
    b"\0",
    b"\xff",
];

/// A fresh input: pieces at random, a valid document, brackets nested
/// about as deep as the default limit, or bytes at random, for `build`.
pub fn generate(rng: &mut Rng) -> Vec<u8> {
    let mut out = Vec::new();
    match rng.below(4) {
        0 => {
            for _ in 0..1 + rng.below(100) {
                let pieces = if rng.one_in(2) { SCALARS } else { JUNK };
                out.extend_from_slice(rng.pick(pieces));
            }
        }
        1 => value(rng, 0, &mut out),
        2 => {
            let n = 995 + rng.below(10);
            out.extend(std::iter::repeat_n(b'[', n));
            out.extend(std::iter::repeat_n(b']', n));
        }
        _ => out.extend((0..1 + rng.below(200)).map(|_| rng.below(256) as u8)),
    }
    out
}

fn value(rng: &mut Rng, depth: usize, out: &mut Vec<u8>) {
    let kind = if depth > 6 { 0 } else { rng.below(4) };
    if kind <= 1 {
        out.extend_from_slice(rng.pick(SCALARS));
        return;
    }
    let object = kind == 3;
    out.push(if object { b'{' } else { b'[' });
    for i in 0..rng.below(6) {
        if i > 0 {
            out.push(b',');
        }
        if object {
            out.extend_from_slice(rng.pick(&[b"\"a\"" as &[u8], b"\"b\"", b"\"\""]));
            out.push(b':');
        }
        value(rng, depth + 1, out);
    }
    out.push(if object { b'}' } else { b']' });
}

/// Decodes `input` with both modules and with comments allowed, and
/// encodes what comes back, then encodes the value `build` makes of it,
/// each with both modules and with sorted keys, without an indent and with
/// one; `Some(bytes)` if the state held more than `limit` allows.
pub fn run(input: &[u8], limit: usize) -> Option<usize> {
    let lua = Lua::new_with(StdLib::NONE, LuaOptions::new()).ok()?;
    lua.set_memory_limit(limit).ok()?;
    lua.set_step_limit(Some(2_000_000));
    let modules = moonlet_json::open(&lua).ok()?;
    let new: Function = modules.json.get("new").ok()?;
    let sorted: Table = new.call(()).ok()?;
    let indented: Table = new.call(()).ok()?;
    // The first byte says whether unsupported values are left out, and
    // how wide the indent is.
    let first = input.first().copied().unwrap_or(0);
    let indent = lua
        .create_string(" ".repeat(1 + usize::from(first >> 1 & 3) * 3))
        .ok()?;
    let settings = [
        (&sorted, "encode_sort_keys", Value::Boolean(true)),
        (
            &sorted,
            "encode_skip_unsupported_value_types",
            Value::Boolean(first & 1 == 1),
        ),
        (&indented, "encode_sort_keys", Value::Boolean(true)),
        (
            &indented,
            "encode_skip_unsupported_value_types",
            Value::Boolean(first & 1 == 1),
        ),
        (&indented, "encode_indent", Value::String(indent)),
        (&indented, "decode_allow_comment", Value::Boolean(true)),
    ];
    for (module, name, value) in settings {
        module
            .get::<Function>(name)
            .ok()?
            .call::<Value>(value)
            .ok()?;
    }
    let decode: Function = modules.json.get("decode").ok()?;
    let text = lua.create_string(input).ok()?;
    let mut values = Vec::new();
    for module in [&modules.json, &modules.safe, &indented] {
        if let Ok(decode) = module.get::<Function>("decode") {
            values.extend(decode.call::<Value>(text.clone()).ok());
        }
    }
    // The seeds are long Lua files: their first KB builds value enough.
    let steps = &input[..input.len().min(1024)];
    values.extend(build(&lua, &modules.json, steps).ok());
    for value in values {
        let mut texts = Vec::new();
        for module in [&modules.json, &modules.safe, &sorted, &indented] {
            let text = match module.get::<Function>("encode") {
                Ok(encode) => encode.call::<Value>(value.clone()).ok(),
                Err(_) => None,
            };
            if let Some(Value::String(text)) = &text
                && let Err(Error::RuntimeError(m)) = decode.call::<Value>(text.clone())
            {
                panic!("encode wrote a text decode refuses: {m}");
            }
            texts.push(text);
        }
        if let [.., Some(Value::String(plain)), Some(Value::String(laid))] = &texts[..] {
            assert!(
                without_layout(laid.as_bytes()) == plain.as_bytes(),
                "the indent changed more than the layout"
            );
        }
    }
    let used = lua.used_memory();
    (used > limit).then_some(used)
}

/// `text` without the spaces and new lines outside its strings.
fn without_layout(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let (mut inside, mut escaped) = (false, false);
    for &b in text {
        if !inside && (b == b' ' || b == b'\n') {
            continue;
        }
        out.push(b);
        if !inside {
            inside = b == b'"';
        } else if escaped {
            escaped = false;
        } else {
            escaped = b == b'\\';
            inside = b != b'"';
        }
    }
    out
}

/// A value built from the input's bytes, one step each, the low four bits
/// saying which: tables opened and closed, keys in order, after a hole, far
/// off or of other kinds, values of every type, cycles, and the metatables
/// lua-cjson heeds; the high four bits choose among the kinds.
fn build(lua: &Lua, json: &Table, input: &[u8]) -> moonlet::Result<Value> {
    let null: Value = json.get("null")?;
    let empty_array: Value = json.get("empty_array")?;
    let root = lua.create_table()?;
    // The tables still open, each with the index its next value goes to.
    let mut open = vec![(root.clone(), 1i64)];
    let mut key: Option<Value> = None;
    for &b in input {
        let high = usize::from(b >> 4);
        let value = match b & 15 {
            0 if open.len() < 1100 => {
                let t = lua.create_table()?;
                put(&mut open, &mut key, Value::Table(t.clone()))?;
                open.push((t, 1));
                continue;
            }
            1 if open.len() > 1 => {
                open.pop();
                continue;
            }
            2 => Value::Integer([i64::MIN, -1, 0, 7, i64::MAX][high % 5]),
            3 => Value::Number(
                [
                    0.5,
                    -0.0,
                    1e300,
                    f64::NAN,
                    f64::INFINITY,
                    -f64::INFINITY,
                    1.0 / 3.0,
                    9.3e18,
                ][high % 8],
            ),
            4 => {
                let bytes: &[&[u8]] = &[
                    b"",
                    b"a/b",
                    b"\"\\",
                    b"\0\x1f\x7f",
                    b"\xff\xc3",
                    b"\xe2\x82\xac",
                    b"[ ]{ },: \\",
                ];
                Value::String(lua.create_string(bytes[high % 7])?)
            }
            5 => {
                let f = lua.create_function(|_, _: MultiValue| Ok(()))?;
                match high % 2 {
                    0 => Value::Function(f),
                    _ => Value::Thread(lua.create_thread(f)?),
                }
            }
            6 => [
                Value::Nil,
                null.clone(),
                empty_array.clone(),
                Value::Boolean(true),
            ][high % 4]
                .clone(),
            7 => Value::Table(if high % 2 == 0 {
                root.clone()
            } else {
                open[open.len() - 1].0.clone()
            }),
            8 | 9 => {
                if let Some((_, next)) = open.last_mut() {
                    *next += if b & 15 == 8 {
                        1 + high as i64
                    } else {
                        100 * (1 + high as i64)
                    };
                }
                continue;
            }
            10 => {
                key = Some(Value::String(lua.create_string(format!("k{high}"))?));
                continue;
            }
            11 => {
                let k = [
                    0.0,
                    -1.0,
                    1.5,
                    f64::INFINITY,
                    -f64::INFINITY,
                    9.3e18,
                    1.0,
                    3.0,
                ][high % 8];
                key = Some(Value::Number(k));
                continue;
            }
            12 => {
                key = Some(match high % 3 {
                    0 => Value::Boolean(true),
                    1 => Value::Table(lua.create_table()?),
                    _ => null.clone(),
                });
                continue;
            }
            13 => {
                let top = &open[open.len() - 1].0;
                top.set_metatable(metatable(lua, json, high)?)?;
                continue;
            }
            14 => {
                if let Some((_, next)) = open.last_mut() {
                    *next = 1;
                }
                continue;
            }
            15 => Value::String(lua.create_string("x/".repeat(high * 20))?),
            _ => continue,
        };
        put(&mut open, &mut key, value)?;
    }
    Ok(Value::Table(root))
}

/// Puts a value in the table on top, at the key given or at its next index.
fn put(open: &mut [(Table, i64)], key: &mut Option<Value>, value: Value) -> moonlet::Result<()> {
    let Some((t, next)) = open.last_mut() else {
        return Ok(());
    };
    match key.take() {
        Some(k) => t.raw_set(k, value),
        None => {
            *next += 1;
            t.raw_set(*next - 1, value)
        }
    }
}

/// One of the metatables lua-cjson heeds, or one it does not: `array_mt`,
/// `empty_array_mt`, a `__len` that answers a number, raises, or cannot be
/// called, with or without an `__index`.
fn metatable(lua: &Lua, json: &Table, which: usize) -> moonlet::Result<Option<Table>> {
    if which == 0 {
        return Ok(None);
    }
    if which <= 2 {
        return json.get(if which == 1 {
            "array_mt"
        } else {
            "empty_array_mt"
        });
    }
    let mt = lua.create_table()?;
    let n = which as i64 - 6;
    match which % 4 {
        0 => mt.raw_set("__len", lua.create_function(move |_, _: MultiValue| Ok(n))?)?,
        1 => mt.raw_set(
            "__len",
            lua.create_function(|_, _: MultiValue| Err::<(), _>(Error::runtime("boom")))?,
        )?,
        2 => mt.raw_set("__len", n)?,
        _ => {}
    }
    if which >= 8 {
        mt.raw_set(
            "__index",
            lua.create_function(|_, (_, k): (Value, Value)| Ok(k))?,
        )?;
    }
    Ok(Some(mt))
}
