//! moonlet: a Lua 5.4 engine in safe Rust, to embed in Rust programs.
//!
//! It implements the language itself (lexer, parser, compiler, virtual
//! machine, garbage collector and standard libraries) and offers an
//! embedding API shaped like mlua's.
//!
//! ```
//! use moonlet::{Lua, StdLib, LuaOptions, Function};
//!
//! let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH, LuaOptions::new())?;
//! lua.set_memory_limit(16 << 20)?;
//! lua.set_step_limit(Some(1_000_000));
//! let greet = lua.create_function(|_, name: String| Ok(format!("hello, {name}")))?;
//! lua.globals().set("greet", greet)?;
//! lua.load("function handler(who) return greet(who) end").set_name("example.lua").exec()?;
//! let handler: Function = lua.globals().get("handler")?;
//! assert_eq!(handler.call::<String>("world")?, "hello, world");
//! # Ok::<(), moonlet::Error>(())
//! ```
//!
//! A state is used from one thread: it is neither `Send` nor `Sync`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod api;
mod ast;
mod compiler;
mod coro;
mod cov;
mod error;
mod heap;
mod hook;
mod lexer;
pub mod number;
mod parser;
mod proto;
mod stack;
mod stdlib;
mod table;
mod text;
mod value;
mod vm;

pub use api::{
    Buffer, Call, Chunk, FromLua, FromLuaMulti, Function, IntoLua, IntoLuaMulti, Lua, LuaOptions,
    MultiValue, Poll, StdLib, String, Table, TablePairs, TableSequence, Thread, ThreadStatus,
    Value, Variadic,
};
pub use error::{Error, Result};

/// The manual's chapters, whose Rust examples run as doctests.
#[cfg(doctest)]
mod manual {
    #[doc = include_str!("../manual/01-getting-started.md")]
    struct GettingStarted;
    #[doc = include_str!("../manual/02-values.md")]
    struct Values;
    #[doc = include_str!("../manual/03-limits.md")]
    struct Limits;
    #[doc = include_str!("../manual/04-sandboxing.md")]
    struct Sandboxing;
    #[doc = include_str!("../manual/05-errors.md")]
    struct Errors;
    #[doc = include_str!("../manual/06-pausing.md")]
    struct Pausing;
    #[doc = include_str!("../manual/07-libraries.md")]
    struct Libraries;
    #[doc = include_str!("../manual/08-scripts.md")]
    struct Scripts;
}

#[cfg(feature = "coverage")]
#[doc(hidden)]
pub use cov::take_coverage;
