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

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod decode;
mod encode;

use moonlet::{Buffer, Error, FromLua, Function, Lua, MultiValue, Table, Value};
use std::cell::RefCell;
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

/// The settings of one module, with lua-cjson's defaults.
#[derive(Clone)]
struct Settings {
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
    /// Arrays and objects nested deeper are an error.
    decode_max_depth: usize,
    /// NaN, infinities, hexadecimal, `+` and leading zeros read.
    decode_invalid_numbers: bool,
    /// Decoded arrays get `array_mt`.
    decode_array_with_array_mt: bool,
    /// `/* */` and `//` comments read as white space.
    decode_allow_comment: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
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
            decode_max_depth: 1000,
            decode_invalid_numbers: true,
            decode_array_with_array_mt: false,
            decode_allow_comment: false,
        }
    }
}

/// What `encode_invalid_numbers` makes of NaN and the infinities.
#[derive(Clone, Copy)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "set from Lua with the other settings' functions")
)]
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
    settings: RefCell<Settings>,
    /// Reports errors instead of raising them.
    safe: bool,
    shared: Rc<Shared>,
}

/// A function value that is an error to call, as `null` is.
fn refuse_call(lua: &Lua, message: &'static str) -> moonlet::Result<Function> {
    lua.create_function(move |lua, _: MultiValue| -> moonlet::Result<()> {
        Err(lua.error_with_position(message))
    })
}

fn module(lua: &Lua, shared: &Rc<Shared>, safe: bool) -> moonlet::Result<Table> {
    let m = Rc::new(Module {
        settings: RefCell::new(Settings::default()),
        safe,
        shared: shared.clone(),
    });
    let t = lua.create_table_with_capacity(0, 16)?;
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
    t.raw_set(
        "encode_sort_keys",
        flag_setting(lua, &m, |s| &mut s.encode_sort_keys)?,
    )?;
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

/// A setting function for a flag: `true`, `false`, "on" or "off" sets it,
/// nil or nothing keeps it; it returns the flag. A bad argument raises in
/// both modules, as in lua-cjson.
fn flag_setting(
    lua: &Lua,
    m: &Rc<Module>,
    field: fn(&mut Settings) -> &mut bool,
) -> moonlet::Result<Function> {
    let m = m.clone();
    lua.create_function(move |lua, args: MultiValue| {
        let mut settings = m.settings.borrow_mut();
        let flag = field(&mut settings);
        match args.as_slice() {
            [] | [Value::Nil] => {}
            [Value::Boolean(b)] => *flag = *b,
            [Value::String(s)] if s == "on" => *flag = true,
            [Value::String(s)] if s == "off" => *flag = false,
            [v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))] => {
                let text = moonlet::String::from_lua(v.clone(), lua)?;
                let option = format!("invalid option '{}'", text.to_string_lossy());
                return Err(bad_argument(1, option));
            }
            [v] => {
                let expected = format!("string expected, got {}", v.type_name());
                return Err(bad_argument(1, expected));
            }
            _ => return Err(bad_argument(2, "found too many arguments".into())),
        }
        Ok(*flag)
    })
}

fn bad_argument(pos: usize, message: String) -> Error {
    Error::BadArgument {
        pos,
        cause: Rc::new(Error::RuntimeError(message)),
    }
}

/// `encode(value)`.
fn encode_call(lua: &Lua, m: &Module, args: &[Value]) -> Result<Value, Fail> {
    let [value] = args else {
        return Err(Fail::Arg(1, "expected 1 argument".into()));
    };
    let settings = m.settings.borrow().clone();
    let text = encode::encode(lua, value.clone(), &settings, &m.shared)?;
    Ok(Value::String(text))
}

/// `decode(text)`: a string, or a number read as its text.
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
    let settings = m.settings.borrow().clone();
    decode::decode(lua, text.as_bytes(), &settings, &m.shared)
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
