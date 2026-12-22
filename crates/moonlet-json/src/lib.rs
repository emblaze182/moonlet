//! JSON for moonlet's scripts, with the interface of lua-cjson 2.1.0.20
//! (the maintained line), so that scripts written for it run by changing
//! the name they load.
//!
//! ```
//! let lua = moonlet::Lua::new();
//! let modules = moonlet_json::open(&lua)?;
//! lua.globals().set("json", modules.json)?;
//! let n: i64 = lua.load(r#"return json.decode('{"a": [1, 2, 3]}').a[3]"#).eval()?;
//! assert_eq!(n, 3);
//! # Ok::<(), moonlet::Error>(())
//! ```
//!
//! [`open`] makes the two modules of a state: `json`, which raises its
//! errors, and `json.safe`, which returns them.
//!
//! The [manual] goes on from here: [Getting started] gives the modules to
//! scripts, [For script authors] says what they do and where they differ
//! from lua-cjson, and [Limits] and [Settings] cover the rest. The engine
//! has [a manual of its own].
//!
//! [manual]: https://emblaze182.github.io/moonlet/json/
//! [Getting started]: https://emblaze182.github.io/moonlet/json/01-getting-started.html
//! [For script authors]: https://emblaze182.github.io/moonlet/json/02-scripts.html
//! [Limits]: https://emblaze182.github.io/moonlet/json/03-limits.html
//! [Settings]: https://emblaze182.github.io/moonlet/json/04-settings.html
//! [a manual of its own]: https://emblaze182.github.io/moonlet/manual/

#![doc(
    html_logo_url = "https://emblaze182.github.io/moonlet/logo/rustdoc-logo.svg",
    html_favicon_url = "https://emblaze182.github.io/moonlet/logo/favicon.svg"
)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod decode;
mod encode;

/// The README, the site's recipes (one needs both crates) and the manual's
/// chapters, whose Rust examples run as doctests.
#[cfg(doctest)]
mod manual {
    #[doc = include_str!("../README.md")]
    struct Readme;
    #[doc = include_str!("../../../site/recipes.md")]
    struct Recipes;
    #[doc = include_str!("../manual/01-getting-started.md")]
    struct GettingStarted;
    #[doc = include_str!("../manual/02-scripts.md")]
    struct Scripts;
    #[doc = include_str!("../manual/03-limits.md")]
    struct Limits;
    #[doc = include_str!("../manual/04-settings.md")]
    struct Settings;
}

use moonlet::{Buffer, Error, FromLua, Function, Lua, MultiValue, Table, Value};
use std::cell::Cell;
use std::rc::Rc;

/// The two modules of a state: they share `null`, `empty_array`,
/// `array_mt` and `empty_array_mt`.
pub struct Modules {
    /// Raises its errors, as lua-cjson's `cjson`.
    pub json: Table,
    /// Reports its errors as `nil` and the message, as `cjson.safe`.
    pub safe: Table,
}

/// Makes `json` and `json.safe` for `lua`. A host puts either or both
/// where its scripts look for them, by convention under those names.
pub fn open(lua: &Lua) -> moonlet::Result<Modules> {
    let shared = Rc::new(Shared {
        null: refuse_call(lua, "attempt to call json.null")?,
        empty_array: refuse_call(lua, "attempt to call json.empty_array")?,
        array_mt: lua.create_table()?,
        empty_array_mt: lua.create_table()?,
    });
    Ok(Modules {
        json: module(lua, &shared, false)?,
        safe: module(lua, &shared, true)?,
    })
}

/// What the modules of a state share.
struct Shared {
    /// What JSON `null` decodes to.
    null: Function,
    /// What encodes as `[]`.
    empty_array: Function,
    /// The metatable that marks a table as an array.
    array_mt: Table,
    /// The metatable that marks a table as an array when it is empty.
    empty_array_mt: Table,
}

/// The settings of one module, with lua-cjson's defaults: plain values,
/// the encoder's and the decoder's apart, so that a call copies only its
/// own.
#[derive(Clone, Copy)]
struct Settings {
    encode: EncodeSettings,
    decode: DecodeSettings,
    /// Stored and returned only: no buffer is kept between calls.
    encode_keep_buffer: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            encode: EncodeSettings::default(),
            decode: DecodeSettings::default(),
            encode_keep_buffer: true,
        }
    }
}

/// What `encode` reads, each named as the function that sets it.
#[derive(Clone, Copy)]
struct EncodeSettings {
    /// An excessively sparse array is an object instead of an error. An
    /// array is excessively sparse when the ratio is not 0, its largest
    /// index passes the safe limit, and it is more than the ratio times
    /// its count of elements.
    encode_sparse_convert: bool,
    encode_sparse_ratio: u32,
    encode_sparse_safe: u32,
    /// Tables nested deeper are an error.
    encode_max_depth: usize,
    /// Significant digits of floats.
    encode_number_precision: usize,
    encode_invalid_numbers: Invalid,
    /// An empty table is `{}`, else `[]`.
    encode_empty_table_as_object: bool,
    /// `/` is written `\/`.
    encode_escape_forward_slash: bool,
    /// Functions and threads are left out instead of an error.
    encode_skip_unsupported_value_types: bool,
    /// Object keys in the byte order of their texts.
    encode_sort_keys: bool,
    /// Each element on a line of its own, indented with the module's
    /// indent string once for each table around it: on when that string
    /// is not empty.
    encode_indent: bool,
}

impl Default for EncodeSettings {
    fn default() -> EncodeSettings {
        EncodeSettings {
            encode_sparse_convert: false,
            encode_sparse_ratio: 2,
            encode_sparse_safe: 10,
            encode_max_depth: 1000,
            encode_number_precision: 14,
            encode_invalid_numbers: Invalid::Refuse,
            encode_empty_table_as_object: true,
            encode_escape_forward_slash: true,
            encode_skip_unsupported_value_types: false,
            encode_sort_keys: false,
            encode_indent: false,
        }
    }
}

/// What `decode` reads, each named as the function that sets it.
#[derive(Clone, Copy)]
struct DecodeSettings {
    /// Arrays and objects nested deeper are an error.
    decode_max_depth: usize,
    /// NaN, infinities, hexadecimal, `+` and leading zeros read.
    decode_invalid_numbers: bool,
    /// Decoded arrays get `array_mt`.
    decode_array_with_array_mt: bool,
    /// `/* */` and `//` comments read as white space.
    decode_allow_comment: bool,
}

impl Default for DecodeSettings {
    fn default() -> DecodeSettings {
        DecodeSettings {
            decode_max_depth: 1000,
            decode_invalid_numbers: true,
            decode_array_with_array_mt: false,
            decode_allow_comment: false,
        }
    }
}

/// What `encode_invalid_numbers` makes of NaN and the infinities.
#[derive(Clone, Copy)]
enum Invalid {
    /// An error.
    Refuse,
    /// `NaN`, `Infinity` and `-Infinity`.
    Write,
    /// `null`.
    Null,
}

/// One module: `json`, `json.safe`, or one made by `new()`.
struct Module {
    /// Copied when a call starts: a setting changed while it runs, from a
    /// `__len` or a finalizer, waits for the next call.
    settings: Cell<Settings>,
    /// Reports errors instead of raising them.
    safe: bool,
    shared: Rc<Shared>,
    /// The indent string at index 1, when there is one: held in the state,
    /// where its bytes count as the state's memory.
    indent: Table,
}

/// A function value that is an error to call, as `null` is.
fn refuse_call(lua: &Lua, message: &'static str) -> moonlet::Result<Function> {
    lua.create_function(move |lua, _: MultiValue| -> moonlet::Result<()> {
        Err(lua.error_with_position(message))
    })
}

fn module(lua: &Lua, shared: &Rc<Shared>, safe: bool) -> moonlet::Result<Table> {
    let m = Rc::new(Module {
        settings: Cell::new(Settings::default()),
        safe,
        shared: shared.clone(),
        indent: lua.create_table()?,
    });
    let t = lua.create_table_with_capacity(0, 32)?;
    t.raw_set("_NAME", "json")?;
    t.raw_set("_VERSION", env!("CARGO_PKG_VERSION"))?;
    t.raw_set("null", &shared.null)?;
    t.raw_set("empty_array", &shared.empty_array)?;
    t.raw_set("array_mt", &shared.array_mt)?;
    t.raw_set("empty_array_mt", &shared.empty_array_mt)?;
    let shared = shared.clone();
    t.raw_set(
        "new",
        lua.create_function(move |lua, _: MultiValue| module(lua, &shared, safe))?,
    )?;
    let flags: [(&str, Field<bool>); 8] = [
        ("encode_keep_buffer", |s| &mut s.encode_keep_buffer),
        ("encode_empty_table_as_object", |s| {
            &mut s.encode.encode_empty_table_as_object
        }),
        ("encode_escape_forward_slash", |s| {
            &mut s.encode.encode_escape_forward_slash
        }),
        ("encode_skip_unsupported_value_types", |s| {
            &mut s.encode.encode_skip_unsupported_value_types
        }),
        ("encode_sort_keys", |s| &mut s.encode.encode_sort_keys),
        ("decode_invalid_numbers", |s| {
            &mut s.decode.decode_invalid_numbers
        }),
        ("decode_array_with_array_mt", |s| {
            &mut s.decode.decode_array_with_array_mt
        }),
        ("decode_allow_comment", |s| {
            &mut s.decode.decode_allow_comment
        }),
    ];
    for (name, field) in flags {
        t.raw_set(name, flag_setting(lua, &m, field)?)?;
    }
    let integers: [(&str, Field<usize>, i64); 3] = [
        (
            "encode_max_depth",
            |s| &mut s.encode.encode_max_depth,
            MAX_INT,
        ),
        (
            "decode_max_depth",
            |s| &mut s.decode.decode_max_depth,
            MAX_INT,
        ),
        (
            "encode_number_precision",
            |s| &mut s.encode.encode_number_precision,
            16,
        ),
    ];
    for (name, field, max) in integers {
        t.raw_set(name, integer_setting(lua, &m, field, max)?)?;
    }
    t.raw_set("encode_invalid_numbers", invalid_numbers_setting(lua, &m)?)?;
    t.raw_set("encode_sparse_array", sparse_setting(lua, &m)?)?;
    t.raw_set("encode_indent", indent_setting(lua, &m)?)?;
    let e = m.clone();
    t.raw_set(
        "encode",
        lua.create_function(move |lua, args: MultiValue| {
            finish(lua, e.safe, encode_call(lua, &e, &args))
        })?,
    )?;
    t.raw_set(
        "decode",
        lua.create_function(move |lua, args: MultiValue| {
            finish(lua, m.safe, decode_call(lua, &m, &args))
        })?,
    )?;
    Ok(t)
}

/// Where a setting function finds its setting.
type Field<T> = fn(&mut Settings) -> &mut T;

/// The largest integer setting, as lua-cjson takes them.
const MAX_INT: i64 = 2147483647;

/// A setting function for a flag: `true`, `false`, "on" or "off" sets it,
/// nil or nothing keeps it; it returns the flag. A bad argument raises in
/// both modules, as in lua-cjson.
fn flag_setting(lua: &Lua, m: &Rc<Module>, field: Field<bool>) -> moonlet::Result<Function> {
    let m = m.clone();
    lua.create_function(move |lua, args: MultiValue| {
        at_most(&args, 1)?;
        let new = flag(lua, args.first(), 1)?;
        Ok(change(&m, field, new))
    })
}

/// A setting function for an integer from 1 to `max`, read as Lua reads
/// an integer argument; it returns the setting.
fn integer_setting(
    lua: &Lua,
    m: &Rc<Module>,
    field: Field<usize>,
    max: i64,
) -> moonlet::Result<Function> {
    let m = m.clone();
    lua.create_function(move |lua, args: MultiValue| {
        at_most(&args, 1)?;
        let new = integer(lua, args.first(), 1, (1, max))?;
        Ok(change(&m, field, new.map(|i| i as usize)) as i64)
    })
}

/// `encode_invalid_numbers`: a flag, or "null" to write them as `null`.
fn invalid_numbers_setting(lua: &Lua, m: &Rc<Module>) -> moonlet::Result<Function> {
    let m = m.clone();
    lua.create_function(move |lua, args: MultiValue| {
        at_most(&args, 1)?;
        let new = match args.first() {
            Some(Value::String(s)) if s == "null" => Some(Invalid::Null),
            v => flag(lua, v, 1)?.map(|on| if on { Invalid::Write } else { Invalid::Refuse }),
        };
        Ok(
            match change(&m, |s| &mut s.encode.encode_invalid_numbers, new) {
                Invalid::Refuse => Value::Boolean(false),
                Invalid::Write => Value::Boolean(true),
                Invalid::Null => Value::String(lua.create_string("null")?),
            },
        )
    })
}

/// `encode_sparse_array([convert[, ratio[, safe]]])`: each changed only
/// when given; it returns all three.
fn sparse_setting(lua: &Lua, m: &Rc<Module>) -> moonlet::Result<Function> {
    let m = m.clone();
    lua.create_function(move |lua, args: MultiValue| {
        at_most(&args, 3)?;
        let convert = flag(lua, args.first(), 1)?;
        let ratio = integer(lua, args.get(1), 2, (0, MAX_INT))?;
        let safe = integer(lua, args.get(2), 3, (0, MAX_INT))?;
        let convert = change(&m, |s| &mut s.encode.encode_sparse_convert, convert);
        let ratio = ratio.map(|i| i as u32);
        let ratio = change(&m, |s| &mut s.encode.encode_sparse_ratio, ratio);
        let safe = safe.map(|i| i as u32);
        let safe = change(&m, |s| &mut s.encode.encode_sparse_safe, safe);
        Ok((convert, i64::from(ratio), i64::from(safe)))
    })
}

/// `encode_indent([indent])`: a string, or a number as its text; it
/// returns the indent.
fn indent_setting(lua: &Lua, m: &Rc<Module>) -> moonlet::Result<Function> {
    let m = m.clone();
    lua.create_function(move |lua, args: MultiValue| {
        at_most(&args, 1)?;
        match args.first() {
            None | Some(Value::Nil) => {}
            Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => {
                let text = moonlet::String::from_lua(v.clone(), lua)?;
                let on = !text.as_bytes().is_empty();
                m.indent.raw_set(1, on.then_some(text))?;
                change(&m, |s| &mut s.encode.encode_indent, Some(on));
            }
            Some(v) => {
                let expected = format!("string expected, got {}", v.type_name());
                return Err(bad_argument(1, expected));
            }
        }
        match m.indent.raw_get(1)? {
            Some(text) => Ok(text),
            None => lua.create_string(""),
        }
    })
}

/// Sets the setting `field` to `new`, when given; returns the setting.
fn change<T: Copy>(m: &Module, field: Field<T>, new: Option<T>) -> T {
    let mut settings = m.settings.get();
    let setting = field(&mut settings);
    *setting = new.unwrap_or(*setting);
    let now = *setting;
    m.settings.set(settings);
    now
}

/// Refuses more than `max` arguments, at the first one too many, nil or
/// not, as lua-cjson does.
fn at_most(args: &[Value], max: usize) -> moonlet::Result<()> {
    if args.len() > max {
        return Err(bad_argument(max + 1, "found too many arguments".into()));
    }
    Ok(())
}

/// A flag argument at `pos`: `true`, `false`, "on" or "off"; None for nil
/// or none. A number is an option by its text, as in lua-cjson.
fn flag(lua: &Lua, arg: Option<&Value>, pos: usize) -> moonlet::Result<Option<bool>> {
    let text = match arg {
        None | Some(Value::Nil) => return Ok(None),
        Some(Value::Boolean(b)) => return Ok(Some(*b)),
        Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => {
            moonlet::String::from_lua(v.clone(), lua)?
        }
        Some(v) => {
            let expected = format!("string expected, got {}", v.type_name());
            return Err(bad_argument(pos, expected));
        }
    };
    match text.as_bytes() {
        b"on" => Ok(Some(true)),
        b"off" => Ok(Some(false)),
        _ => {
            let option = format!("invalid option '{}'", text.to_string_lossy());
            Err(bad_argument(pos, option))
        }
    }
}

/// An integer argument at `pos`, read as Lua reads one (a numeric string
/// too), within `range`; None for nil or none. A value out of range is
/// refused as argument 1 wherever it is, as lua-cjson refuses it.
fn integer(
    lua: &Lua,
    arg: Option<&Value>,
    pos: usize,
    (min, max): (i64, i64),
) -> moonlet::Result<Option<i64>> {
    let Some(v) = arg.filter(|v| !v.is_nil()) else {
        return Ok(None);
    };
    let n = match i64::from_lua(v.clone(), lua) {
        Ok(n) => n,
        Err(_) if f64::from_lua(v.clone(), lua).is_ok() => {
            let message = "number has no integer representation";
            return Err(bad_argument(pos, message.into()));
        }
        Err(_) => {
            let expected = format!("number expected, got {}", v.type_name());
            return Err(bad_argument(pos, expected));
        }
    };
    if n < min || n > max {
        let range = format!("expected integer between {min} and {max}");
        return Err(bad_argument(1, range));
    }
    Ok(Some(n))
}

fn bad_argument(pos: usize, message: String) -> Error {
    Error::BadArgument {
        pos,
        cause: Rc::new(Error::RuntimeError(message)),
    }
}

/// `encode(value)`.
#[inline(never)]
fn encode_call(lua: &Lua, m: &Module, args: &[Value]) -> Result<Value, Fail> {
    let [value] = args else {
        return Err(Fail::Arg(1, "expected 1 argument".into()));
    };
    let settings = m.settings.get().encode;
    let text = if settings.encode_indent {
        // The indent string, held for the call.
        let indent: moonlet::String = m.indent.raw_get(1)?;
        encode::encode(lua, value.clone(), &settings, indent.as_bytes(), &m.shared)?
    } else {
        encode::encode(lua, value.clone(), &settings, b"", &m.shared)?
    };
    Ok(Value::String(text))
}

/// `decode(text)`: a string, or a number read as its text.
#[inline(never)]
fn decode_call(lua: &Lua, m: &Module, args: &[Value]) -> Result<Value, Fail> {
    let [arg] = args else {
        return Err(Fail::Arg(1, "expected 1 argument".into()));
    };
    let text = match arg {
        Value::String(s) => s.clone(),
        Value::Integer(_) | Value::Number(_) => {
            moonlet::String::from_lua(arg.clone(), lua).map_err(Fail::Lua)?
        }
        other => {
            return Err(Fail::Arg(
                1,
                format!("string expected, got {}", other.type_name()),
            ));
        }
    };
    let settings = m.settings.get().decode;
    decode::decode(lua, text.as_bytes(), settings, &m.shared)
}

/// Why a call failed.
enum Fail {
    /// lua-cjson's message for the text or the value.
    Text(String),
    /// A bad argument: its position and what is wrong with it.
    Arg(usize, String),
    /// An error of the engine: the step limit, memory, or a metamethod's.
    Lua(Error),
}

impl From<Error> for Fail {
    fn from(e: Error) -> Fail {
        Fail::Lua(e)
    }
}

/// A call's result: raised as lua-cjson raises it, or, in a safe module,
/// reported as `nil` and the message, as `cjson.safe` reports it. The step
/// limit is never reported. Inlined in each module function: with two
/// callers the compiler did not, and a `decode` call cost 85 instructions
/// more, and its loop more too, the code around it placed worse.
#[inline(always)]
fn finish(lua: &Lua, safe: bool, r: Result<Value, Fail>) -> moonlet::Result<MultiValue> {
    let message = match r {
        Ok(v) => return Ok(MultiValue::from_vec(vec![v])),
        Err(Fail::Lua(Error::StepLimit)) => return Err(Error::StepLimit),
        Err(Fail::Text(m)) if !safe => return Err(lua.error_with_position(m)),
        Err(Fail::Arg(pos, m)) if !safe => return Err(bad_argument(pos, m)),
        Err(Fail::Lua(e)) if !safe => return Err(e),
        Err(Fail::Text(m)) => m,
        Err(Fail::Arg(pos, m)) => format!("bad argument #{pos} to '?' ({m})"),
        Err(Fail::Lua(Error::RuntimeError(m) | Error::MemoryError(m))) => m,
        Err(Fail::Lua(e)) => e.to_string(),
    };
    Ok(MultiValue::from_vec(vec![
        Value::Nil,
        Value::String(lua.create_string(message)?),
    ]))
}

/// What a table handle held in Rust keeps outside the engine's count: its
/// root, 56 bytes that allocators round to 64, and the root's slot in the
/// state's list of roots, 16.
const HANDLE_ROOT: usize = 64 + 16;

/// What a string held in Rust keeps outside the engine's count, at most: a
/// string of 8 to 18 bytes is copied, in 48 bytes at most; a longer one
/// shares the engine's bytes.
const STRING_COPY: usize = 48;

/// Memory a call holds in Rust, counted against the state's limit while
/// the call runs: a buffer kept at that many bytes, which the memory limit
/// stops as it stops the engine's own structures.
struct Weight {
    buffer: Buffer,
}

impl Weight {
    fn new(lua: &Lua) -> moonlet::Result<Weight> {
        Ok(Weight {
            buffer: lua.create_buffer()?,
        })
    }

    /// Counts `bytes` in all, if that is more than counted so far.
    fn hold(&mut self, bytes: usize) -> moonlet::Result<()> {
        const ZEROS: [u8; 4096] = [0; 4096];
        while self.buffer.len() < bytes {
            let n = (bytes - self.buffer.len()).min(ZEROS.len());
            self.buffer.push(&ZEROS[..n])?;
        }
        Ok(())
    }
}

/// What the modules share, for the tests of the encoder and the decoder.
#[cfg(test)]
fn test_shared(lua: &Lua) -> Shared {
    let function = || lua.create_function(|_, ()| Ok(())).expect("function");
    Shared {
        null: function(),
        empty_array: function(),
        array_mt: lua.create_table().expect("array_mt"),
        empty_array_mt: lua.create_table().expect("empty_array_mt"),
    }
}
