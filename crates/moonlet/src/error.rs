//! The error type of the embedding API.

use std::fmt;
use std::rc::Rc;

/// What can go wrong between the host and a script.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Error {
    /// The source does not parse. `message` is complete, with the chunk's
    /// name and line (`[string "x"]:3: 'end' expected near <eof>`).
    SyntaxError {
        /// The whole message.
        message: String,
        /// The source ended too soon: more input could make it valid.
        incomplete_input: bool,
    },
    /// An error raised while running: a message with its position.
    RuntimeError(String),
    /// The state's memory limit was reached.
    MemoryError(String),
    /// The call ran out of the steps it may take (`Lua::set_step_limit`).
    StepLimit,
    /// A value could not be converted from Lua to a Rust type.
    FromLuaConversionError {
        /// The Lua type of the value.
        from: &'static str,
        /// The Rust type asked for.
        to: String,
        /// Why, when there is more to say.
        message: Option<String>,
    },
    /// A Rust value could not be converted to Lua.
    ToLuaConversionError {
        /// The Rust type of the value.
        from: String,
        /// The Lua type it was to become.
        to: &'static str,
        /// Why, when there is more to say.
        message: Option<String>,
    },
    /// A host function was called with a bad argument: what converting
    /// its arguments returns (`FromLuaMulti::from_lua_args`), or what the
    /// host returns itself. A script sees it as a library function's,
    /// "f.lua:3: bad argument #1 to 'send' (string expected, got table)",
    /// and a host whose call it ends gets that text as a `RuntimeError`.
    BadArgument {
        /// Its position, from 1.
        pos: usize,
        /// What was wrong with it.
        cause: Rc<Error>,
    },
    /// The state this handle belongs to is gone, or is busy in a way that
    /// does not allow this call.
    StateUnavailable(&'static str),
    /// An error of the host's own.
    External(Rc<dyn std::error::Error>),
}

impl Error {
    /// A runtime error with this message, as host functions return.
    pub fn runtime<T: fmt::Display>(message: T) -> Self {
        Error::RuntimeError(message.to_string())
    }

    /// Wraps an error of the host's own.
    pub fn external<E: std::error::Error + 'static>(err: E) -> Self {
        Error::External(Rc::new(err))
    }
}

impl Error {
    /// What a script sees when a host function returns this error: the
    /// message alone, without this type's "runtime error: " and the like,
    /// as a C library's `lua_error` would raise it.
    pub(crate) fn script_text(&self) -> String {
        match self {
            Error::RuntimeError(m) => m.clone(),
            Error::SyntaxError { message, .. } => message.clone(),
            other => other.to_string(),
        }
    }

    /// What is wrong with an argument, in C Lua's words where it has some
    /// ("string expected, got table"), for "bad argument #1 to 'f' (...)".
    pub(crate) fn argument_problem(&self) -> String {
        let Error::FromLuaConversionError { from, to, message } = self else {
            return match self {
                Error::BadArgument { cause, .. } => cause.argument_problem(),
                other => other.script_text(),
            };
        };
        let expected = match to.as_str() {
            "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize"
            | "f32" | "f64" => "number",
            "String" | "&str" | "Vec<u8>" => "string",
            "Table" => "table",
            "Function" => "function",
            "Thread" => "thread",
            // A host's own type: its message, or its name.
            other => {
                return match message {
                    Some(m) => m.clone(),
                    None => format!("{other} expected, got {from}"),
                };
            }
        };
        match message.as_deref() {
            Some(m @ crate::api::NO_INTEGER) => m.to_string(),
            Some("out of range") => "value out of range".to_string(),
            // The right type, but not usable (a string that is not UTF-8).
            Some(m) if *from == expected => m.to_string(),
            _ => format!("{expected} expected, got {from}"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SyntaxError { message, .. } => write!(f, "syntax error: {message}"),
            Error::RuntimeError(message) => write!(f, "runtime error: {message}"),
            Error::MemoryError(message) => write!(f, "memory error: {message}"),
            Error::StepLimit => write!(f, "too many steps"),
            Error::FromLuaConversionError { from, to, message } => {
                write!(f, "error converting Lua {from} to {to}")?;
                if let Some(m) = message {
                    write!(f, " ({m})")?;
                }
                Ok(())
            }
            Error::ToLuaConversionError { from, to, message } => {
                write!(f, "error converting {from} to Lua {to}")?;
                if let Some(m) = message {
                    write!(f, " ({m})")?;
                }
                Ok(())
            }
            Error::BadArgument { pos, cause } => write!(f, "bad argument #{pos}: {cause}"),
            Error::StateUnavailable(why) => write!(f, "Lua state unavailable: {why}"),
            Error::External(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

/// A result with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
