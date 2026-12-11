//! Runs Lua with moonlet, for tests and comparisons with C Lua:
//! `moonlet file.lua [args...]` or `moonlet -e 'code'`.

#![forbid(unsafe_code)]

use moonlet::{Lua, LuaOptions, StdLib, Value};
use std::cell::OnceCell;
use std::process::ExitCode;
use std::rc::Rc;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lua = match Lua::new_with(
        StdLib::ALL_SAFE | StdLib::DEBUG | StdLib::OS,
        LuaOptions::new(),
    ) {
        Ok(lua) => lua,
        Err(e) => {
            eprintln!("moonlet: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (source, name, script_args) = match args.first().map(String::as_str) {
        Some("-e") => match args.get(1) {
            Some(code) => (
                code.clone().into_bytes(),
                "=(command line)".to_string(),
                &args[2..],
            ),
            None => {
                eprintln!("moonlet: '-e' needs an argument");
                return ExitCode::FAILURE;
            }
        },
        Some(path) => match std::fs::read(path) {
            Ok(mut bytes) => {
                // A first line starting with '#' is skipped, as lua does.
                if bytes.first() == Some(&b'#') {
                    let end = bytes
                        .iter()
                        .position(|&c| c == b'\n')
                        .unwrap_or(bytes.len());
                    bytes.drain(..end);
                }
                (bytes, format!("@{path}"), &args[1..])
            }
            Err(e) => {
                eprintln!("moonlet: cannot open {path}: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => {
            eprintln!("usage: moonlet file.lua [args...] | moonlet -e 'code'");
            return ExitCode::FAILURE;
        }
    };
    let result = (|| -> moonlet::Result<()> {
        let arg = lua.create_table()?;
        for (i, a) in script_args.iter().enumerate() {
            arg.raw_set(i as i64 + 1, a.as_str())?;
        }
        lua.globals().set("arg", arg)?;
        // Warnings go to stderr, as lua writes them.
        lua.set_warning_function(|msg| eprintln!("Lua warning: {msg}"));
        add_runner_functions(&lua)?;
        let values: Vec<Value> = script_args
            .iter()
            .map(|a| lua.create_string(a).map(Value::String))
            .collect::<Result<_, _>>()?;
        lua.load(source)
            .set_name(name)
            .call::<()>(moonlet::MultiValue::from_vec(values))
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let message = match &e {
                moonlet::Error::RuntimeError(m) => m.clone(),
                moonlet::Error::SyntaxError { message, .. } => message.clone(),
                other => other.to_string(),
            };
            eprintln!("moonlet: {message}");
            ExitCode::FAILURE
        }
    }
}

/// `json` and `json.safe` from moonlet-json, for `require`. Both are made
/// at the first `require` of either, so that a script that uses neither
/// does not pay for them, and the two share `null` and the metatables.
fn add_json(lua: &Lua, preload: &moonlet::Table) -> moonlet::Result<()> {
    let made: Rc<OnceCell<moonlet_json::Modules>> = Rc::default();
    for name in ["json", "json.safe"] {
        let made = made.clone();
        let loader = lua.create_function(move |lua, _: moonlet::MultiValue| {
            let pick = |m: &moonlet_json::Modules| match name {
                "json" => m.json.clone(),
                _ => m.safe.clone(),
            };
            if let Some(modules) = made.get() {
                return Ok(pick(modules));
            }
            let modules = moonlet_json::open(lua)?;
            let module = pick(&modules);
            let _ = made.set(modules);
            Ok(module)
        })?;
        preload.raw_set(name, loader)?;
    }
    Ok(())
}

/// What the runner adds for the official test suite, which the engine
/// itself does not have: `require` (with `package.loaded` and
/// `package.preload`) and `loadfile` for Lua files in the current folder,
/// `io.write`, and a stand-in `io.stdin` value.
fn add_runner_functions(lua: &Lua) -> moonlet::Result<()> {
    let globals = lua.globals();
    let package = lua.create_table()?;
    let loaded = lua.create_table()?;
    for name in [
        "string",
        "table",
        "math",
        "utf8",
        "coroutine",
        "os",
        "debug",
        "_G",
    ] {
        let lib: Value = globals.raw_get(name)?;
        if !lib.is_nil() {
            loaded.raw_set(name, lib)?;
        }
    }
    package.raw_set("loaded", &loaded)?;
    let preload = lua.create_table()?;
    add_json(lua, &preload)?;
    package.raw_set("preload", preload)?;
    package.raw_set("path", "./?.lua")?;
    globals.raw_set("package", &package)?;
    loaded.raw_set("package", &package)?;
    let pkg = package.clone();
    let require = lua.create_function(move |lua, name: String| {
        let loaded: moonlet::Table = pkg.raw_get("loaded")?;
        let cached: Value = loaded.raw_get(name.as_str())?;
        if !cached.is_nil() {
            return Ok(cached);
        }
        let preload: moonlet::Table = pkg.raw_get("preload")?;
        let loader: Value = preload.raw_get(name.as_str())?;
        let value: Value = if let Value::Function(f) = loader {
            f.call(name.as_str())?
        } else {
            let path = format!("{}.lua", name.replace('.', "/"));
            let source = std::fs::read(&path)
                .map_err(|e| moonlet::Error::runtime(format!("module '{name}' not found: {e}")))?;
            lua.load(source)
                .set_name(format!("@{path}"))
                .call(name.as_str())?
        };
        let value = if value.is_nil() {
            Value::Boolean(true)
        } else {
            value
        };
        loaded.raw_set(name.as_str(), value.clone())?;
        Ok(value)
    })?;
    globals.raw_set("require", require)?;
    let loadfile = lua.create_function(|lua, name: String| {
        let source = std::fs::read(&name)
            .map_err(|e| moonlet::Error::runtime(format!("cannot open {name}: {e}")))?;
        Ok(Value::Function(
            lua.load(source)
                .set_name(format!("@{name}"))
                .into_function()?,
        ))
    })?;
    globals.raw_set("loadfile", loadfile)?;
    let io = lua.create_table()?;
    // Numbers are written as C's "%.14g" writes floats, as lua does.
    let format: moonlet::Function = globals
        .raw_get::<moonlet::Table>("string")?
        .raw_get("format")?;
    let write = lua.create_function(move |_, parts: moonlet::Variadic<Value>| {
        use std::io::Write;
        for (i, v) in parts.iter().enumerate() {
            let text: moonlet::String = match v {
                Value::String(s) => s.clone(),
                Value::Integer(n) => format.call(("%d", *n))?,
                Value::Number(f) => format.call(("%.14g", *f))?,
                other => {
                    return Err(moonlet::Error::BadArgument {
                        pos: i + 1,
                        cause: std::rc::Rc::new(moonlet::Error::FromLuaConversionError {
                            from: other.type_name(),
                            to: "String".into(),
                            message: None,
                        }),
                    });
                }
            };
            let _ = std::io::stdout().lock().write_all(text.as_bytes());
        }
        Ok(())
    })?;
    globals.raw_set("io", &io)?;
    io.raw_set("write", write)?;
    // Only its identity is used by the suite.
    io.raw_set("stdin", lua.create_function(|_, ()| Ok(()))?)?;
    loaded.raw_set("io", &io)?;
    Ok(())
}
