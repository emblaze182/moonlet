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
//!
//! # What to read first
//!
//! The [manual] teaches all of this with examples that run as tests. Here
//! is where each part of the API begins, and the chapter about it:
//!
//! - **A state:** [`Lua::new_with`] makes one with the libraries you choose,
//!   and [`Lua::load`] takes source text to run ([Getting started]).
//! - **What passes between Rust and Lua:** [`Value`], [`Table`],
//!   [`Function`] and [`String`], and the Rust types that convert to them
//!   ([Values]).
//! - **Scripts you do not trust:** [`Lua::set_memory_limit`] and
//!   [`Lua::set_step_limit`] ([Limits]), and what a script can reach
//!   ([Sandboxing]).
//! - **What can go wrong:** [`Error`] ([Errors]).
//! - **Calls that pause:** [`Function::start`], [`Call::resume`] and
//!   [`Lua::yield_function`] ([Pausing]).
//! - **Libraries of your own:** [`Lua::create_function`],
//!   [`Lua::charge_steps`] and [`Buffer`] ([Writing a library]).
//!
//! [For script authors] says what a script finds in moonlet.
//!
//! [manual]: https://emblaze182.github.io/moonlet/manual/
//! [Getting started]: https://emblaze182.github.io/moonlet/manual/01-getting-started.html
//! [Values]: https://emblaze182.github.io/moonlet/manual/02-values.html
//! [Limits]: https://emblaze182.github.io/moonlet/manual/03-limits.html
//! [Sandboxing]: https://emblaze182.github.io/moonlet/manual/04-sandboxing.html
//! [Errors]: https://emblaze182.github.io/moonlet/manual/05-errors.html
//! [Pausing]: https://emblaze182.github.io/moonlet/manual/06-pausing.html
//! [Writing a library]: https://emblaze182.github.io/moonlet/manual/07-libraries.html
//! [For script authors]: https://emblaze182.github.io/moonlet/manual/08-scripts.html

#![doc(
    html_logo_url = "https://emblaze182.github.io/moonlet/logo/rustdoc-logo.svg",
    html_favicon_url = "https://emblaze182.github.io/moonlet/logo/favicon.svg"
)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod api;
mod compiler;
mod coro;
mod cov;
mod error;
mod heap;
mod hook;
mod lexer;
pub mod number;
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

/// The README and the manual's chapters, whose Rust examples run as
/// doctests.
#[cfg(doctest)]
mod manual {
    #[doc = include_str!("../../../README.md")]
    struct Readme;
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
