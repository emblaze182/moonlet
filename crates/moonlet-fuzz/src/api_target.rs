//! The `api` target: the input's bytes as host API calls in any order, on
//! two states at once, with values passed between them (which must be an
//! error, never a confusion of the two).

use moonlet::{Buffer, Error, Function, Lua, LuaOptions, MultiValue, StdLib, Value};
use std::cell::RefCell;

const SNIPPETS: &[&str] = &[
    "return ...",
    "return {...}",
    "local t = ... ; t.x = 1 return t",
    "error('e')",
    "error({})",
    "return function(...) return ... end",
    "x = (x or 0) + 1 return x",
    "return coroutine.wrap(function(...) coroutine.yield(...) return 2 end)",
    "return coroutine.create(function() end)",
    "while true do end",
    "local s = string.rep('x', 1 << 24) return #s",
    "return setmetatable({}, {__gc = function() error('in gc') end})",
    "collectgarbage() return collectgarbage('count')",
    "return string.format('%q', ...)",
    "return pcall(...)",
    "return select('#', ...)",
    "return next(...)",
    "local f = ... return f(1, 2)",
    "local t = ... return t[1], #t, rawlen(t)",
    "return setmetatable({}, {__index = function(t, k) return k end})",
    "local t <close> = setmetatable({}, {__close = function() error('closing') end}) return 1",
    "return 1 +",
    "return table.unpack({...})",
    "local a = {} for i = 1, 1e6 do a[i] = i end return #a",
    "return load(...)",
    "warn('@on') warn('w') return 0",
    "return function(...) local x = coroutine.yield(...) return x, coroutine.yield(x) end",
    "return coroutine.create(function() error({}) end)",
];

/// Reads the input a byte at a time; zeros past its end.
struct Bytes<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bytes<'_> {
    fn byte(&mut self) -> u8 {
        let b = self.data.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        b
    }

    fn done(&self) -> bool {
        self.at >= self.data.len()
    }
}

fn new_state(limit: usize) -> Lua {
    let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::new()).unwrap_or_default();
    let _ = lua.set_memory_limit(limit);
    lua.set_step_limit(Some(100_000));
    lua.set_warning_function(|_| {});
    if let Ok(print) = lua.create_function(|_, _: MultiValue| Ok(())) {
        let _ = lua.globals().set("print", print);
    }
    lua
}

fn host_function(lua: &Lua, kind: u8) -> moonlet::Result<Function> {
    match kind % 9 {
        0 => lua.create_function(|_, args: MultiValue| Ok(args)),
        1 => lua.create_function(|_, ()| Err::<(), _>(Error::runtime("host error"))),
        // Calls back into Lua.
        2 => lua.create_function(|lua, args: MultiValue| {
            lua.load("local f = ... if type(f) == 'function' then return f(select(2, ...)) end return ...")
                .call::<MultiValue>(args)
        }),
        // Takes typed arguments, which may not convert.
        3 => lua.create_function(|_, (a, b): (i64, std::string::String)| Ok(format!("{a}{b}"))),
        // Work charged as a library outside the engine charges it.
        5 => lua.create_function(|lua, n: i64| lua.charge_steps(n as u64)),
        // A result built in a counted buffer.
        6 => lua.create_function(|lua, (s, n): (moonlet::String, i64)| {
            let mut out = lua.create_buffer()?;
            for _ in 0..n.clamp(0, 1 << 16) {
                out.push(s.as_bytes())?;
            }
            if n % 3 == 0 {
                out.truncate(n.unsigned_abs() as usize % 7);
            }
            out.take_string()
        }),
        7 => lua.create_function(|lua, ()| Err::<(), _>(lua.error_with_position("positioned"))),
        // Holds a buffer until the collector frees the function.
        8 => {
            let held = RefCell::new(lua.create_buffer()?);
            lua.create_function(move |_, s: moonlet::String| {
                let mut held = held.borrow_mut();
                held.push(s.as_bytes())?;
                Ok(held.len())
            })
        }
        _ => lua.create_function(|lua, ()| {
            let f: Function = lua.globals().get("f")?;
            f.call::<Value>(())
        }),
    }
}

/// Up to 300 calls; every result must be a value or an error.
pub fn run(input: &[u8]) {
    let mut b = Bytes { data: input, at: 0 };
    let limits = [256 << 10, 4 << 20, 64 << 20];
    let mut states = [new_state(limits[1]), new_state(limits[2])];
    let mut pool: Vec<Value> = Vec::new();
    let mut buffers: Vec<Buffer> = Vec::new();
    let mut calls = 0;
    while !b.done() && calls < 300 {
        calls += 1;
        let op = b.byte();
        let which = (op & 1) as usize;
        let lua = &states[which];
        let pick = |b: &mut Bytes, pool: &Vec<Value>| -> Value {
            if pool.is_empty() {
                Value::Integer(i64::from(b.byte()))
            } else {
                pool[b.byte() as usize % pool.len()].clone()
            }
        };
        match (op >> 1) % 30 {
            0 => {
                if let Ok(t) = lua.create_table() {
                    pool.push(Value::Table(t));
                }
            }
            1 => {
                let n = b.byte() as usize % 64;
                let bytes: Vec<u8> = (0..n).map(|_| b.byte()).collect();
                if let Ok(s) = lua.create_string(&bytes) {
                    pool.push(Value::String(s));
                }
            }
            2 => {
                if let Ok(f) = host_function(lua, b.byte()) {
                    pool.push(Value::Function(f));
                }
            }
            3 => {
                let key = ["f", "x", "t", "s", "_G", "print"][b.byte() as usize % 6];
                let v = pick(&mut b, &pool);
                let _ = lua.globals().set(key, v);
            }
            4 => {
                let key = ["f", "x", "t", "s", "_G", "print"][b.byte() as usize % 6];
                if let Ok(v) = lua.globals().get::<Value>(key) {
                    pool.push(v);
                }
            }
            5 | 6 => {
                if let Value::Table(t) = pick(&mut b, &pool) {
                    let k = pick(&mut b, &pool);
                    let v = pick(&mut b, &pool);
                    let _ = match b.byte() % 5 {
                        0 => t.set(k, v).map(|_| Value::Nil),
                        1 => t.get::<Value>(k),
                        2 => t.raw_set(k, v).map(|_| Value::Nil),
                        3 => t.raw_get::<Value>(k),
                        _ => Ok(Value::Integer(t.raw_len() as i64)),
                    }
                    .map(|v| pool.push(v));
                }
            }
            7 | 8 => {
                let src = SNIPPETS[b.byte() as usize % SNIPPETS.len()];
                let nargs = b.byte() % 4;
                let args: Vec<Value> = (0..nargs).map(|_| pick(&mut b, &pool)).collect();
                if let Ok(results) = lua
                    .load(src)
                    .set_name("=snippet")
                    .call::<MultiValue>(MultiValue::from_vec(args))
                {
                    pool.extend(results.into_vec());
                }
            }
            9 => {
                if let Value::Function(f) = pick(&mut b, &pool) {
                    let nargs = b.byte() % 4;
                    let args: Vec<Value> = (0..nargs).map(|_| pick(&mut b, &pool)).collect();
                    if let Ok(results) = f.call::<MultiValue>(MultiValue::from_vec(args)) {
                        pool.extend(results.into_vec());
                    }
                }
            }
            10 => {
                let _ = lua.set_memory_limit(limits[b.byte() as usize % limits.len()]);
            }
            // No `None`: without a limit, `while true do end` is the host's
            // own hang.
            11 => lua.set_step_limit([Some(10), Some(1000), Some(100_000)][b.byte() as usize % 3]),
            12 => {
                let _ = lua.gc_collect();
            }
            13 => {
                if !pool.is_empty() {
                    let i = b.byte() as usize % pool.len();
                    pool.swap_remove(i);
                }
            }
            14 => {
                let _ = lua.used_memory();
                if let Value::String(s) = pick(&mut b, &pool) {
                    let _ = (s.to_str().is_ok(), s.to_string_lossy(), s.as_bytes().len());
                }
            }
            15 => {
                // A state replaced: values of the old one live on in the pool.
                let limit = limits[b.byte() as usize % limits.len()];
                states[which] = new_state(limit);
            }
            16 => {
                let src: Vec<u8> = (0..b.byte() % 32).map(|_| b.byte()).collect();
                let _ = lua
                    .load(&src)
                    .set_name("=random")
                    .into_function()
                    .map(|f| pool.push(Value::Function(f)));
            }
            17 => lua.set_warnings(b.byte().is_multiple_of(2)),
            // Later calls must fail cleanly; op 15 brings a fresh state.
            19 => {
                let _ = lua.close();
            }
            // Tables walked and grown from the host, with metamethods.
            22 => {
                if let Value::Table(t) = pick(&mut b, &pool) {
                    let n = b.byte() as usize % 50;
                    // An error ends the iterator, so `flatten` ends too.
                    for (k, v) in t.pairs::<Value, Value>().take(n).flatten() {
                        if b.byte().is_multiple_of(4) {
                            let _ = t.raw_set(k, Value::Nil);
                        }
                        pool.push(v);
                    }
                    let _ = t.sequence_values::<Value>().take(n).count();
                    let _ = (t.len(), t.is_empty(), t.contains_key(pick(&mut b, &pool)));
                    let _ = t.push(pick(&mut b, &pool));
                }
            }
            23 => {
                let items: Vec<(Value, Value)> = (0..b.byte() % 8)
                    .map(|_| (pick(&mut b, &pool), pick(&mut b, &pool)))
                    .collect();
                if let Ok(t) = lua.create_table_from(items) {
                    pool.push(Value::Table(t));
                }
            }
            24 => {
                if let Value::Table(env) = pick(&mut b, &pool) {
                    let src = SNIPPETS[b.byte() as usize % SNIPPETS.len()];
                    if let Ok(results) = lua
                        .load(src)
                        .set_environment(env)
                        .call::<MultiValue>(MultiValue::new())
                    {
                        pool.extend(results.into_vec());
                    }
                }
            }
            // Coroutines driven by the host.
            20 => {
                if let Value::Function(f) = pick(&mut b, &pool)
                    && let Ok(t) = lua.create_thread(f)
                {
                    pool.push(Value::Thread(t));
                }
            }
            21 => {
                if let Value::Thread(t) = pick(&mut b, &pool) {
                    let nargs = b.byte() % 3;
                    let args: Vec<Value> = (0..nargs).map(|_| pick(&mut b, &pool)).collect();
                    let _ = t.status();
                    if let Ok(results) = t.resume::<MultiValue>(MultiValue::from_vec(args)) {
                        pool.extend(results.into_vec());
                    }
                    let _ = t.status();
                }
            }
            18 => {
                let v = pick(&mut b, &pool);
                let _ = (v.type_name(), v.is_nil(), format!("{v:?}"));
                let bits = (0..8).fold(0u64, |n, _| n << 8 | u64::from(b.byte()));
                let precision = match b.byte() {
                    255 => usize::MAX,
                    p => usize::from(p) * 4,
                };
                let _ = moonlet::number::format_g(f64::from_bits(bits), precision);
            }
            // Metatables, raw; another state's must be an error.
            26 => {
                if let Value::Table(t) = pick(&mut b, &pool) {
                    let _ = match pick(&mut b, &pool) {
                        Value::Table(m) if !b.byte().is_multiple_of(4) => t.set_metatable(Some(m)),
                        Value::Nil => t.set_metatable(None),
                        _ => t.metatable().map(|m| pool.extend(m.map(Value::Table))),
                    };
                }
            }
            // Identity: a handle equals its clones, whatever the state.
            27 => {
                let (x, y) = (pick(&mut b, &pool), pick(&mut b, &pool));
                match (&x, &y) {
                    (Value::Table(p), Value::Table(q)) => {
                        assert!(p == &p.clone());
                        let _ = p == q;
                    }
                    (Value::Function(p), Value::Function(q)) => {
                        assert!(p == &p.clone());
                        let _ = p == q;
                    }
                    (Value::Thread(p), Value::Thread(q)) => {
                        assert!(p == &p.clone());
                        let _ = p == q;
                    }
                    _ => {}
                }
                let _ = lua.charge_steps(u64::from(b.byte()) << (b.byte() % 64));
            }
            // Buffers the host keeps, which may outlive their state.
            28 => {
                if let Ok(buffer) = lua.create_buffer() {
                    buffers.push(buffer);
                }
            }
            29 => {
                if !buffers.is_empty() {
                    let i = b.byte() as usize % buffers.len();
                    let n = 1usize << (b.byte() % 21);
                    let _ = match b.byte() % 6 {
                        0 | 1 => buffers[i].push(&vec![b'b'; n]),
                        2 => buffers[i]
                            .take_string()
                            .map(|s| pool.push(Value::String(s))),
                        3 => {
                            buffers[i].truncate(n);
                            Ok(())
                        }
                        4 => {
                            let _ = (buffers[i].as_bytes().len(), buffers[i].is_empty());
                            buffers[i].clear();
                            Ok(())
                        }
                        _ => {
                            buffers.swap_remove(i);
                            Ok(())
                        }
                    };
                }
            }
            _ => {
                let copy = lua.clone();
                let _ = copy.globals().raw_len();
            }
        }
    }
}
