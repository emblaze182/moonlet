//! The base library (manual §6.1).

use super::Bytes;
use super::{LibCont, LoadError, set_field};
use crate::heap::{HeldStr, Native, NativeKind};
use crate::number::float_to_int;
use crate::value::*;
use crate::vm::{Args, Builtin, Cont, Event, Flow, RtError, Vm};
use std::io::Write;

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    let g = vm.globals;
    let funcs: [(&'static str, Builtin); 19] = [
        ("assert", assert),
        ("error", error),
        ("pcall", pcall),
        ("xpcall", xpcall),
        ("print", print),
        ("type", type_),
        ("tostring", tostring),
        ("tonumber", tonumber),
        ("next", next),
        ("select", select),
        ("rawget", rawget),
        ("rawset", rawset),
        ("rawequal", rawequal),
        ("rawlen", rawlen),
        ("setmetatable", setmetatable),
        ("getmetatable", getmetatable),
        ("load", load),
        ("collectgarbage", collectgarbage),
        ("warn", warn),
    ];
    for (name, f) in funcs {
        let v = vm.builtin(name, f)?;
        set_field(vm, g, name, v)?;
    }
    // `ipairs` and `pairs` keep their iterators as upvalues.
    let iter = vm.builtin("ipairs_iterator", ipairs_iter)?;
    let ipairs = with_upvals(vm, "ipairs", ipairs, &[iter])?;
    set_field(vm, g, "ipairs", ipairs)?;
    let next_fn = vm.builtin("next", next)?;
    let pairs = with_upvals(vm, "pairs", pairs, &[next_fn])?;
    set_field(vm, g, "pairs", pairs)?;
    set_field(vm, g, "_G", Value::Table(g))?;
    let version = vm.new_string(b"Lua 5.4")?;
    set_field(vm, g, "_VERSION", version)?;
    Ok(())
}

fn with_upvals(
    vm: &mut Vm,
    name: &'static str,
    f: Builtin,
    upvals: &[Value],
) -> Result<Value, RtError> {
    let n = vm.heap.new_native(Native {
        kind: NativeKind::Builtin(f),
        upvals: upvals.to_vec().into_boxed_slice(),
        shown: 0,
        name: std::borrow::Cow::Borrowed(name),
    })?;
    Ok(Value::Native(n))
}

fn upval(vm: &Vm, a: &Args, i: usize) -> Value {
    vm.heap
        .native(a.func)
        .upvals
        .get(i)
        .copied()
        .unwrap_or(Value::Nil)
}

fn assert(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.check_any(&a, 0)?;
    if v.truthy() {
        return Ok(Flow::Return(a.n));
    }
    if a.n >= 2 {
        // The message as given, with no position.
        return Err(RtError::value(vm.arg(&a, 1)));
    }
    Err(vm.rt_msg("assertion failed!"))
}

fn error(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.arg(&a, 0);
    let level = vm.opt_int(&a, 1, 1)?;
    if let (Value::Str(s), true) = (v, level > 0) {
        // Finding the level looks at the frames down to it.
        vm.charge_frames(level as usize, vm.frames.len())?;
        if let Some(at) = vm.position(level as usize) {
            let mut text = Bytes::default();
            text.append(vm, at.as_bytes())?;
            text.push(vm, b' ')?;
            text.append(vm, &vm.heap.str(s).held())?;
            return Err(RtError::value(vm.new_string(&text)?));
        }
    }
    Err(RtError::value(v))
}

fn pcall(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    vm.check_any(&a, 0)?;
    Ok(vm.call_then(a.base, a.n - 1, Cont::Pcall))
}

fn xpcall(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let handler = vm.arg(&a, 1);
    if a.n < 2 || !handler.is_function() {
        return Err(vm.type_error(&a, 1, "function"));
    }
    // f, then its arguments after the handler.
    vm.stack.copy_within(a.base + 2..a.base + a.n, a.base + 1);
    Ok(vm.call_then(a.base, a.n - 2, Cont::Xpcall { handler }))
}

/// A unique text for an object, standing for C Lua's address, as
/// glibc's `%p` writes one. `None` for values that are not objects.
pub(crate) fn address(v: Value) -> Option<String> {
    let (kind, idx) = match v {
        Value::Table(r) => (1u64, r.idx),
        Value::Closure(r) => (2, r.idx),
        Value::Native(r) => (3, r.idx),
        Value::Str(r) => (4, r.idx),
        Value::Thread(r) => (5, r.idx),
        _ => return None,
    };
    Some(format!(
        "0x{:x}",
        0x5500_0000_0000 | kind << 36 | u64::from(idx) << 4
    ))
}

pub(super) enum Plain {
    String(HeldStr),
    Object(Bytes),
}

impl std::ops::Deref for Plain {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::String(s) => s,
            Self::Object(b) => b,
        }
    }
}

/// `tostring` without `__tostring`: `None` if the value has one.
pub(super) fn plain_tostring(vm: &mut Vm, v: Value) -> Result<Option<Plain>, RtError> {
    if !vm.metamethod(v, vm.event(Event::Tostring)).is_nil() {
        return Ok(None);
    }
    let text = match v {
        Value::Nil => HeldStr::new(b"nil"),
        Value::Bool(true) => HeldStr::new(b"true"),
        Value::Bool(false) => HeldStr::new(b"false"),
        Value::Int(_) | Value::Float(_) => HeldStr::new(&vm.tostring_basic(v).unwrap_or_default()),
        Value::Str(s) => vm.heap.str(s).held(),
        _ => {
            let addr = address(v).unwrap_or_default();
            let bytes = vm.or_collect(None, |vm| {
                Ok(Bytes::utf8(
                    &vm.heap.mem,
                    format_args!("{}: {addr}", vm.type_name_of(v)),
                )?)
            })?;
            return Ok(Some(Plain::Object(bytes)));
        }
    };
    Ok(Some(Plain::String(text)))
}

fn tostring(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.check_any(&a, 0)?;
    if let Value::Str(_) = v
        && vm.metamethod(v, vm.event(Event::Tostring)).is_nil()
    {
        return Ok(Flow::Return(1));
    }
    match plain_tostring(vm, v)? {
        Some(text) => {
            let s = vm.new_string(&text)?;
            vm.ret(&a, &[s])
        }
        None => {
            let h = vm.metamethod(v, vm.event(Event::Tostring));
            let at = a.base + a.n;
            vm.stack[at] = h;
            vm.stack[at + 1] = v;
            Ok(vm.call_then(at, 1, Cont::Tostring))
        }
    }
}

fn write_out(out: &[u8]) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(out);
    let _ = stdout.flush();
}

/// `print` while a `__tostring` runs: the next argument to write, of `n`,
/// and the text so far.
#[derive(Debug)]
pub(crate) struct PrintState {
    next: usize,
    n: usize,
    out: Bytes,
}

fn print(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let mut st = PrintState {
        next: 0,
        n: a.n,
        out: Bytes::default(),
    };
    if print_args(vm, a.base, &mut st)? {
        return Ok(Flow::Return(0));
    }
    Ok(vm.call_then(a.base + a.n, 1, Cont::Lib(LibCont::Print(Box::new(st)))))
}

/// Writes the arguments from `st.next` on; or, at one with a `__tostring`,
/// puts the call of it above them all (`false`).
fn print_args(vm: &mut Vm, base: usize, st: &mut PrintState) -> Result<bool, RtError> {
    while st.next < st.n {
        let v = vm.stack[base + st.next];
        if st.next > 0 {
            st.out.push(vm, b'\t')?;
        }
        st.next += 1;
        let Some(text) = plain_tostring(vm, v)? else {
            let at = base + st.n;
            vm.ensure_stack(at + 3)?;
            vm.stack[at] = vm.metamethod(v, vm.event(Event::Tostring));
            vm.stack[at + 1] = v;
            return Ok(false);
        };
        st.out.append(vm, &text)?;
    }
    st.out.push(vm, b'\n')?;
    write_out(&st.out);
    Ok(true)
}

#[inline(never)]
pub(super) fn print_resume(
    vm: &mut Vm,
    base: usize,
    at: usize,
    n: usize,
    mut st: Box<PrintState>,
) -> Result<Flow, RtError> {
    match if n > 0 { vm.stack[at] } else { Value::Nil } {
        Value::Str(s) => st.out.append(vm, &vm.heap.str(s).held())?,
        v @ (Value::Int(_) | Value::Float(_)) => st
            .out
            .append(vm, &vm.tostring_basic(v).unwrap_or_default())?,
        _ => return Err(vm.rt_msg("'__tostring' must return a string")),
    }
    if print_args(vm, base, &mut st)? {
        return Ok(Flow::Return(0));
    }
    Ok(vm.call_then(at, 1, Cont::Lib(LibCont::Print(st))))
}

fn type_(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.check_any(&a, 0)?;
    let s = vm.new_string(v.type_name().as_bytes())?;
    vm.ret(&a, &[s])
}

fn tonumber(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    if vm.arg(&a, 1).is_nil() {
        let v = vm.check_any(&a, 0)?;
        let n = vm.to_number(v).unwrap_or(Value::Nil);
        return vm.ret(&a, &[n]);
    }
    let base = vm.check_int(&a, 1)?;
    let Value::Str(s) = vm.arg(&a, 0) else {
        return Err(vm.type_error(&a, 0, "string"));
    };
    if !(2..=36).contains(&base) {
        return Err(vm.arg_error(&a, 1, "base out of range"));
    }
    vm.charge_scan(vm.heap.str(s).len())?;
    let bytes = vm.heap.bytes(s);
    let text = {
        let start = bytes
            .iter()
            .position(|c| !crate::lexer::is_space(*c))
            .unwrap_or(bytes.len());
        let end = bytes
            .iter()
            .rposition(|c| !crate::lexer::is_space(*c))
            .map_or(start, |e| e + 1);
        &bytes[start..end]
    };
    let (neg, digits) = match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let mut n: i64 = 0;
    let mut ok = !digits.is_empty();
    for &c in digits {
        match (c as char).to_digit(36) {
            Some(d) if (d as i64) < base => n = n.wrapping_mul(base).wrapping_add(d as i64),
            _ => {
                ok = false;
                break;
            }
        }
    }
    let result = if ok {
        Value::Int(if neg { n.wrapping_neg() } else { n })
    } else {
        Value::Nil
    };
    vm.ret(&a, &[result])
}

fn ipairs(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_any(&a, 0)?;
    let iter = upval(vm, &a, 0);
    vm.ret(&a, &[iter, t, Value::Int(0)])
}

fn ipairs_iter(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let i = vm.check_int(&a, 1)?.wrapping_add(1);
    let t = vm.arg(&a, 0);
    match vm.index_or_handler(t, Value::Int(i), false)? {
        Ok(Value::Nil) => vm.ret(&a, &[Value::Nil]),
        Ok(v) => vm.ret(&a, &[Value::Int(i), v]),
        Err((h, obj)) => {
            let at = a.base + a.n;
            vm.stack[at] = h;
            vm.stack[at + 1] = obj;
            vm.stack[at + 2] = Value::Int(i);
            Ok(vm.call_then(at, 2, Cont::Lib(LibCont::Ipairs { i })))
        }
    }
}

fn pairs(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_any(&a, 0)?;
    let h = vm.metamethod(t, vm.event(Event::Pairs));
    if h.is_nil() {
        let next_fn = upval(vm, &a, 0);
        return vm.ret(&a, &[next_fn, t, Value::Nil]);
    }
    let at = a.base + a.n;
    vm.stack[at] = h;
    vm.stack[at + 1] = t;
    Ok(vm.call_then(at, 1, Cont::Lib(LibCont::Pairs)))
}

fn next(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_table(&a, 0)?;
    let k = vm.arg(&a, 1);
    match vm.heap.table(t).next(k, &vm.heap.strings, vm.heap.seed) {
        None => Err(vm.rt_msg("invalid key to 'next'")),
        Some(None) => vm.ret(&a, &[Value::Nil]),
        Some(Some((k, v))) => vm.ret(&a, &[k, v]),
    }
}

fn select(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let n = a.n as i64;
    if let Value::Str(s) = vm.arg(&a, 0)
        && vm.heap.bytes(s) == b"#"
    {
        return vm.ret(&a, &[Value::Int(n - 1)]);
    }
    let mut i = vm.check_int(&a, 0)?;
    if i < 0 {
        i += n;
    } else if i > n {
        i = n;
    }
    if i < 1 {
        return Err(vm.arg_error(&a, 0, "index out of range"));
    }
    let i = i as usize;
    vm.stack.copy_within(a.base + i..a.base + a.n, a.base);
    Ok(Flow::Return(a.n - i))
}

fn rawget(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_table(&a, 0)?;
    let k = vm.check_any(&a, 1)?;
    let v = vm.raw_get(t, k);
    vm.ret(&a, &[v])
}

fn rawset(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_table(&a, 0)?;
    let k = vm.check_any(&a, 1)?;
    let v = vm.check_any(&a, 2)?;
    vm.raw_set(t, k, v)?;
    vm.ret(&a, &[Value::Table(t)])
}

fn rawequal(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let x = vm.check_any(&a, 0)?;
    let y = vm.check_any(&a, 1)?;
    let eq = vm.heap.raw_eq(x, y);
    vm.ret(&a, &[Value::Bool(eq)])
}

fn rawlen(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let n = match vm.arg(&a, 0) {
        Value::Table(t) => vm.raw_len(t),
        Value::Str(s) => vm.heap.str(s).len() as i64,
        _ => return Err(vm.type_error(&a, 0, "table or string")),
    };
    vm.ret(&a, &[Value::Int(n)])
}

fn setmetatable(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_table(&a, 0)?;
    let mt = match vm.arg(&a, 1) {
        // An absent metatable is not nil (C Lua 5.4).
        _ if a.n < 2 => return Err(vm.type_error(&a, 1, "nil or table")),
        Value::Nil => None,
        Value::Table(m) => Some(m),
        _ => return Err(vm.type_error(&a, 1, "nil or table")),
    };
    if let Some(old) = vm.heap.table(t).meta {
        let protected = vm
            .heap
            .table(old)
            .get_short(vm.event(Event::Metatable), vm.heap.seed);
        if !protected.is_nil() {
            return Err(vm.rt_msg("cannot change a protected metatable"));
        }
    }
    vm.set_metatable(Value::Table(t), mt)?;
    // The first argument is already the result.
    Ok(Flow::Return(1))
}

fn getmetatable(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.check_any(&a, 0)?;
    let result = match vm.metatable(v) {
        None => Value::Nil,
        Some(mt) => {
            let protected = vm.heap.table(mt).get_str(
                vm.event(Event::Metatable),
                &vm.heap.strings,
                vm.heap.seed,
            );
            if protected.is_nil() {
                Value::Table(mt)
            } else {
                protected
            }
        }
    };
    vm.ret(&a, &[result])
}

/// What `load` needs once it has the whole chunk.
#[derive(Debug)]
pub(crate) struct LoadState {
    reader: Value,
    pieces: Bytes,
    name: Option<HeldStr>,
    mode: Option<HeldStr>,
    env: Option<Value>,
}

impl LoadState {
    pub(crate) fn values(&self, out: &mut Vec<Value>) {
        out.push(self.reader);
        if let Some(e) = self.env {
            out.push(e);
        }
    }
}

fn load(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // As C Lua: the mode is checked before the chunk's name.
    let mode = vm.opt_str(&a, 2)?;
    let name = vm.opt_str(&a, 1)?;
    let env = if a.n >= 4 { Some(vm.arg(&a, 3)) } else { None };
    // A number is loaded as its text, as C Lua's `lua_tolstring` gives it.
    let chunk = match vm.arg(&a, 0) {
        n @ (Value::Int(_) | Value::Float(_)) => {
            let text = vm.tostring_basic(n).unwrap_or_default();
            vm.new_string(&text)?
        }
        v => v,
    };
    match chunk {
        Value::Str(s) => {
            let source = vm.heap.str(s).held();
            // C Lua takes the name as a C string: up to its first zero byte.
            let name = name.as_deref().unwrap_or(&source);
            finish_load(
                vm,
                a.base,
                a.base + a.n,
                &source,
                name,
                mode.as_deref(),
                env,
            )
        }
        reader if reader.is_function() => {
            // Call the reader until it gives nil or an empty string.
            let state = LoadState {
                reader,
                pieces: Bytes::default(),
                name,
                mode,
                env,
            };
            call_reader(vm, a.base + a.n, Box::new(state))
        }
        _ => Err(vm.type_error(&a, 0, "function")),
    }
}

fn call_reader(vm: &mut Vm, at: usize, state: Box<LoadState>) -> Result<Flow, RtError> {
    vm.or_collect(Some(at), move |vm| vm.ensure_stack(at + 2))?;
    vm.stack[at] = state.reader;
    Ok(vm.call_then(at, 0, Cont::Lib(LibCont::Load(state))))
}

/// Goes on with `load` after its reader returned a piece.
#[inline(never)]
pub(super) fn load_resume(
    vm: &mut Vm,
    base: usize,
    at: usize,
    n: usize,
    mut state: Box<LoadState>,
) -> Result<Flow, RtError> {
    let piece = if n > 0 { vm.stack[at] } else { Value::Nil };
    // Numbers count as their text, as everywhere a string is expected.
    let text = match piece {
        Value::Str(s) => Some(vm.heap.str(s).held()),
        Value::Int(_) | Value::Float(_) => vm.tostring_basic(piece).map(|b| HeldStr::new(&b)),
        _ => None,
    };
    match (piece, text) {
        (_, Some(bytes)) if !bytes.is_empty() => {
            state.pieces.append(vm, &bytes)?;
            call_reader(vm, at, state)
        }
        (Value::Nil, _) | (_, Some(_)) => {
            let name = state.name.as_deref().unwrap_or(b"=(load)");
            let source = std::mem::take(&mut state.pieces);
            finish_load(
                vm,
                base,
                at,
                &source,
                name,
                state.mode.as_deref(),
                state.env,
            )
        }
        _ => {
            let e = vm.rt_msg("reader function must return a string");
            let msg = vm.error_value(e);
            vm.stack[base] = Value::Nil;
            vm.stack[base + 1] = msg;
            Ok(Flow::Return(2))
        }
    }
}

/// Compiles a whole chunk and puts the function (or nil and the message)
/// at `base`; `load`'s arguments end at `call_end`.
fn finish_load(
    vm: &mut Vm,
    base: usize,
    call_end: usize,
    source: &[u8],
    name: &[u8],
    mode: Option<&[u8]>,
    env: Option<Value>,
) -> Result<Flow, RtError> {
    let fail = |vm: &mut Vm, text: &str| -> Result<Flow, RtError> {
        let m = vm.or_collect(Some(call_end), |vm| {
            vm.ensure_stack(base + 2)?;
            vm.message_string(text)
        })?;
        vm.stack[base] = Value::Nil;
        vm.stack[base + 1] = m;
        Ok(Flow::Return(2))
    };
    let binary = source.first() == Some(&0x1b);
    if let Some(mode) = mode {
        let (kind, letter) = if binary {
            ("binary", b'b')
        } else {
            ("text", b't')
        };
        if !mode.contains(&letter) {
            let msg = vm.or_collect(Some(call_end), |vm| {
                Ok(Bytes::utf8(
                    &vm.heap.mem,
                    format_args!(
                        "attempt to load a {kind} chunk (mode is '{}')",
                        crate::text::quoted_name(mode)
                    ),
                )?)
            })?;
            return fail(
                vm,
                std::str::from_utf8(&msg).map_err(|_| RtError::memory())?,
            );
        }
    }
    if binary {
        return fail(vm, "attempt to load a binary chunk (not supported)");
    }
    // Compiling costs up to about 100 ns a byte (a table of names): one
    // step per byte keeps a step's time bounded.
    vm.charge_steps(source.len())?;
    let name = crate::text::quoted_name(name);
    let encoded;
    let name = match std::str::from_utf8(name.0) {
        Ok(s) if !s.chars().any(crate::text::is_byte) => s,
        _ => {
            encoded = vm.or_collect(Some(call_end), |vm| {
                Ok(Bytes::utf8(&vm.heap.mem, format_args!("{name}"))?)
            })?;
            std::str::from_utf8(&encoded).map_err(|_| RtError::memory())?
        }
    };
    match super::load_chunk_with_room(vm, source, name, env, Some(call_end)) {
        Ok(f) => {
            vm.stack[base] = f;
            Ok(Flow::Return(1))
        }
        Err(LoadError::Syntax(message, _)) => fail(vm, &message),
        Err(LoadError::Memory) => Err(RtError::memory()),
    }
}

fn collectgarbage(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let opt = vm.opt_str(&a, 0)?;
    let opt = opt.as_deref().unwrap_or(b"collect");
    let call_end = Some(a.base + a.n);
    const OPTIONS: [&[u8]; 10] = [
        b"collect",
        b"count",
        b"step",
        b"isrunning",
        b"stop",
        b"restart",
        b"setpause",
        b"setstepmul",
        b"incremental",
        b"generational",
    ];
    // Not while a finalizer runs: the collector is not reentrant.
    if OPTIONS.contains(&opt) && vm.in_finalizer() {
        return vm.ret(&a, &[Value::Nil]);
    }
    match opt {
        b"collect" => {
            // Work as large as the heap, free arena slots included (the
            // sweep visits them): paid for as library work is.
            vm.charge_bytes(vm.heap.mem.total())?;
            vm.collect_from(call_end);
            vm.ret(&a, &[Value::Int(0)])
        }
        b"count" => {
            let kb = vm.heap.mem.live() as f64 / 1024.0;
            vm.ret(&a, &[Value::Float(kb)])
        }
        b"step" => {
            // As much work as allocating that many kilobytes would pay
            // for; a basic step for 0. True if a cycle ended. Paid for as
            // the automatic steps are, by the work done: it grows with
            // `setstepmul` and with the slots a sweep visits, and a large
            // request does at most what is left of the cycle.
            let kb = vm.opt_int(&a, 1, 0)?;
            let bytes = if kb <= 0 {
                0
            } else {
                (kb as u64).saturating_mul(1024)
            };
            let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
            let units = vm.step_units_for(bytes);
            let (ended, done) = vm.gc_work(units, call_end);
            vm.charge_gc_work(done)?;
            vm.ret(&a, &[Value::Bool(ended)])
        }
        b"isrunning" => vm.ret(&a, &[Value::Bool(!vm.gc_stopped)]),
        b"stop" => {
            vm.gc_stopped = true;
            vm.heap.mem.set_threshold(usize::MAX);
            vm.ret(&a, &[Value::Int(0)])
        }
        b"restart" => {
            vm.gc_stopped = false;
            vm.heap.mem.set_threshold(vm.heap.mem.live());
            vm.ret(&a, &[Value::Int(0)])
        }
        b"setpause" => {
            let previous = vm.heap.pause;
            vm.heap.pause = gc_param(vm, &a, 1, 200)?;
            vm.ret(&a, &[Value::Int(i64::from(previous))])
        }
        b"setstepmul" => {
            let previous = vm.heap.stepmul;
            vm.heap.stepmul = gc_param(vm, &a, 1, 100)?;
            vm.ret(&a, &[Value::Int(i64::from(previous))])
        }
        b"incremental" | b"generational" => {
            // There is one collector, incremental; the mode is remembered
            // so the previous one can be returned, as the manual says.
            let previous = if vm.gc_generational {
                &b"generational"[..]
            } else {
                &b"incremental"[..]
            };
            if opt == b"incremental" {
                if vm.opt_int(&a, 1, 0)? != 0 {
                    vm.heap.pause = gc_param(vm, &a, 1, 200)?;
                }
                if vm.opt_int(&a, 2, 0)? != 0 {
                    vm.heap.stepmul = gc_param(vm, &a, 2, 100)?;
                }
            }
            let s = vm.new_string(previous)?;
            vm.gc_generational = opt == b"generational";
            vm.ret(&a, &[s])
        }
        other => {
            let msg = format_args!("invalid option '{}'", crate::text::Quoted(other));
            Err(vm.arg_error(&a, 0, msg))
        }
    }
}

/// A collector parameter in percent, at most 1000% as C Lua keeps them.
fn gc_param(vm: &mut Vm, a: &Args, n: usize, default: u32) -> Result<u32, RtError> {
    let v = vm.opt_int(a, n, i64::from(default))?;
    Ok(v.clamp(0, 1000) as u32)
}

/// `warn(msg1, ...)`: the pieces joined, to the host's warning function;
/// `@on` and `@off` alone turn warnings on and off.
fn warn(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let mut msg = Bytes::default();
    for i in 0..a.n.max(1) {
        let piece = vm.check_str(&a, i)?;
        msg.append(vm, &piece)?;
    }
    if a.n == 1 && msg.first() == Some(&b'@') {
        match &msg[..] {
            b"@on" => vm.warn_on = true,
            b"@off" => vm.warn_on = false,
            _ => {}
        }
    } else {
        vm.warning(&msg)?;
    }
    vm.ret(&a, &[])
}

#[allow(dead_code)]
fn int_of(v: Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(i),
        Value::Float(f) => float_to_int(f),
        _ => None,
    }
}
