//! The `json` target: the input's bytes as a JSON text, decoded by both
//! modules of moonlet-json under a memory and a step limit.

use crate::rng::Rng;
use moonlet::{Function, Lua, LuaOptions, StdLib, Value};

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

/// A fresh input: pieces at random, a valid document, or brackets nested
/// about as deep as the default limit.
pub fn generate(rng: &mut Rng) -> Vec<u8> {
    let mut out = Vec::new();
    match rng.below(3) {
        0 => {
            for _ in 0..1 + rng.below(100) {
                let pieces = if rng.one_in(2) { SCALARS } else { JUNK };
                out.extend_from_slice(rng.pick(pieces));
            }
        }
        1 => value(rng, 0, &mut out),
        _ => {
            let n = 995 + rng.below(10);
            out.extend(std::iter::repeat_n(b'[', n));
            out.extend(std::iter::repeat_n(b']', n));
        }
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

/// Decodes `input` with both modules; `Some(bytes)` if the state held more
/// than `limit` allows.
pub fn run(input: &[u8], limit: usize) -> Option<usize> {
    let lua = Lua::new_with(StdLib::NONE, LuaOptions::new()).ok()?;
    lua.set_memory_limit(limit).ok()?;
    lua.set_step_limit(Some(2_000_000));
    let modules = moonlet_json::open(&lua).ok()?;
    let text = lua.create_string(input).ok()?;
    for module in [&modules.json, &modules.safe] {
        if let Ok(decode) = module.get::<Function>("decode") {
            let _ = decode.call::<Value>(text.clone());
        }
    }
    let used = lua.used_memory();
    (used > limit).then_some(used)
}
