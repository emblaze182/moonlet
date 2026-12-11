//! The base library (manual §6.1).

use super::{LibCont, LoadError, set_field};
use crate::heap::{Native, NativeKind};
use crate::number::{float_to_int, float_to_string};
use crate::value::*;
use crate::vm::{Args, Builtin, Cont, Event, Flow, Request, RtError, Vm};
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
            let mut text = at.into_bytes();
            text.push(b' ');
            text.extend_from_slice(vm.heap.bytes(s));
            return Err(RtError::value(vm.new_string(&text)?));
        }
    }
    Err(RtError::value(v))
}

fn pcall(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    vm.check_any(&a, 0)?;
    Ok(vm.ask(Request::Call {
        at: a.base,
        nargs: a.n - 1,
        then: Cont::Pcall,
    }))
}

fn xpcall(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let handler = vm.arg(&a, 1);
    if a.n < 2 || !handler.is_function() {
        return Err(vm.type_error(&a, 1, "function"));
    }
    // f, then its arguments after the handler.
    vm.stack.copy_within(a.base + 2..a.base + a.n, a.base + 1);
    Ok(vm.ask(Request::Call {
        at: a.base,
        nargs: a.n - 2,
        then: Cont::Xpcall { handler },
    }))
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

/// `tostring` without `__tostring`: `None` if the value has one.
pub(crate) fn plain_tostring(vm: &Vm, v: Value) -> Option<Vec<u8>> {
    if !vm.metamethod(v, vm.event(Event::Tostring)).is_nil() {
        return None;
    }
    Some(match v {
        Value::Nil => b"nil".to_vec(),
        Value::Bool(b) => {
            if b {
                b"true".to_vec()
            } else {
                b"false".to_vec()
            }
        }
        Value::Int(i) => i.to_string().into_bytes(),
        Value::Float(f) => float_to_string(f).into_bytes(),
        Value::Str(s) => vm.heap.bytes(s).to_vec(),
        _ => format!("{}: {}", vm.type_name_of(v), address(v).unwrap_or_default()).into_bytes(),
    })
}

fn tostring(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.check_any(&a, 0)?;
    if let Value::Str(_) = v {
        if vm.metamethod(v, vm.event(Event::Tostring)).is_nil() {
            return Ok(Flow::Return(1));
        }
    }
    match plain_tostring(vm, v) {
        Some(text) => {
            let s = vm.new_string(&text)?;
            vm.ret(&a, &[s])
        }
        None => {
            let h = vm.metamethod(v, vm.event(Event::Tostring));
            let at = a.base + a.n;
            vm.stack[at] = h;
            vm.stack[at + 1] = v;
            Ok(vm.ask(Request::Call {
                at,
                nargs: 1,
                then: Cont::Tostring,
            }))
        }
    }
}

fn write_out(out: &[u8]) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(out);
    let _ = stdout.flush();
}

fn print(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    print_resume_from(vm, a.base, 0, a.n, Vec::new())
}

fn print_resume_from(
    vm: &mut Vm,
    base: usize,
    next: usize,
    n: usize,
    mut out: Vec<u8>,
) -> Result<Flow, RtError> {
    for i in next..n {
        let v = vm.stack[base + i];
        if i > 0 {
            out.push(b'\t');
        }
        match plain_tostring(vm, v) {
            Some(text) => out.extend_from_slice(&text),
            None => {
                let h = vm.metamethod(v, vm.event(Event::Tostring));
                let at = base + n;
                vm.ensure_stack(at + 3)?;
                vm.stack[at] = h;
                vm.stack[at + 1] = v;
                return Ok(vm.ask(Request::Call {
                    at,
                    nargs: 1,
                    then: Cont::Lib(Box::new(LibCont::Print {
                        next: i + 1,
                        n,
                        out,
                    })),
                }));
            }
        }
    }
    out.push(b'\n');
    write_out(&out);
    Ok(Flow::Return(0))
}

pub(super) fn print_resume(
    vm: &mut Vm,
    base: usize,
    at: usize,
    got: usize,
    next: usize,
    n: usize,
    mut out: Vec<u8>,
) -> Result<Flow, RtError> {
    match if got > 0 { vm.stack[at] } else { Value::Nil } {
        Value::Str(s) => out.extend_from_slice(vm.heap.bytes(s)),
        v @ (Value::Int(_) | Value::Float(_)) => {
            out.extend_from_slice(&vm.tostring_basic(v).unwrap_or_default())
        }
        _ => return Err(vm.rt_msg("'__tostring' must return a string")),
    }
    print_resume_from(vm, base, next, n, out)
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
    vm.charge_scan(vm.heap.bytes(s).len())?;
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

/// What indexing gives: a value, or a function to call for it.
pub(crate) enum Lookup {
    Value(Value),
    Call(Value, Value),
}

/// `t[key]` with metamethods, for library functions.
pub(crate) fn lookup(vm: &Vm, t: Value, key: Value) -> Result<Lookup, RtError> {
    let mut t = t;
    for _ in 0..2000 {
        let h = if let Value::Table(tr) = t {
            let v = vm.raw_get(tr, key);
            if !v.is_nil() {
                return Ok(Lookup::Value(v));
            }
            let h = vm.metamethod(t, vm.event(Event::Index));
            if h.is_nil() {
                return Ok(Lookup::Value(Value::Nil));
            }
            h
        } else {
            let h = vm.metamethod(t, vm.event(Event::Index));
            if h.is_nil() {
                return Err(vm.rt_msg(format!("attempt to index a {} value", vm.type_name_of(t))));
            }
            h
        };
        if h.is_function() {
            return Ok(Lookup::Call(h, t));
        }
        t = h;
    }
    Err(vm.rt_msg("'__index' chain too long; possible loop"))
}

fn ipairs(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_any(&a, 0)?;
    let iter = upval(vm, &a, 0);
    vm.ret(&a, &[iter, t, Value::Int(0)])
}

fn ipairs_iter(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let i = vm.check_int(&a, 1)?.wrapping_add(1);
    let t = vm.arg(&a, 0);
    match lookup(vm, t, Value::Int(i))? {
        Lookup::Value(Value::Nil) => vm.ret(&a, &[Value::Nil]),
        Lookup::Value(v) => vm.ret(&a, &[Value::Int(i), v]),
        Lookup::Call(h, obj) => {
            let at = a.base + a.n;
            vm.stack[at] = h;
            vm.stack[at + 1] = obj;
            vm.stack[at + 2] = Value::Int(i);
            Ok(vm.ask(Request::Call {
                at,
                nargs: 2,
                then: Cont::Lib(Box::new(LibCont::Ipairs { i })),
            }))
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
    Ok(vm.ask(Request::Call {
        at,
        nargs: 1,
        then: Cont::Lib(Box::new(LibCont::Pairs)),
    }))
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
    if let Value::Str(s) = vm.arg(&a, 0) {
        if vm.heap.bytes(s) == b"#" {
            return vm.ret(&a, &[Value::Int(n - 1)]);
        }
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
        Value::Str(s) => vm.heap.bytes(s).len() as i64,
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
        let protected =
            vm.heap
                .table(old)
                .get_str(vm.event(Event::Metatable), &vm.heap.strings, vm.heap.seed);
        if !protected.is_nil() {
            return Err(vm.rt_msg("cannot change a protected metatable"));
        }
    }
    vm.set_metatable(Value::Table(t), mt);
    vm.ret(&a, &[Value::Table(t)])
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
#[derive(Clone, Debug)]
pub(crate) struct LoadState {
    reader: Value,
    pieces: Vec<u8>,
    name: Option<std::rc::Rc<[u8]>>,
    mode: Option<std::rc::Rc<[u8]>>,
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
            let source = vm.heap.str(s).bytes.clone();
            // C Lua takes the name as a C string: up to its first zero byte.
            let name = name.map_or_else(|| crate::text::name(&source), |n| crate::text::name(&n));
            finish_load(
                vm,
                a.base,
                a.base + a.n,
                &source,
                &name,
                mode.as_deref(),
                env,
            )
        }
        reader if reader.is_function() => {
            // Call the reader until it gives nil or an empty string.
            let state = LoadState {
                reader,
                pieces: Vec::new(),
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
    vm.ensure_stack(at + 2)?;
    vm.stack[at] = state.reader;
    Ok(vm.ask(Request::Call {
        at,
        nargs: 0,
        then: Cont::Lib(Box::new(LibCont::Load(state))),
    }))
}

/// Goes on with `load` after its reader returned a piece.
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
        Value::Str(s) => Some(vm.heap.bytes(s).to_vec()),
        Value::Int(_) | Value::Float(_) => vm.tostring_basic(piece),
        _ => None,
    };
    match (piece, text) {
        (_, Some(bytes)) if !bytes.is_empty() => {
            state.pieces.extend_from_slice(&bytes);
            vm.check_room(state.pieces.len())?;
            call_reader(vm, at, state)
        }
        (Value::Nil, _) | (_, Some(_)) => {
            let name = state
                .name
                .as_ref()
                .map_or_else(|| "=(load)".to_string(), |n| crate::text::name(n));
            let source = std::mem::take(&mut state.pieces);
            // The arguments are still below the reader's slot, `env` among
            // them.
            finish_load(
                vm,
                base,
                at,
                &source,
                &name,
                state.mode.as_deref(),
                state.env,
            )
        }
        _ => {
            let msg = vm.new_string(b"reader function must return a string")?;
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
    name: &str,
    mode: Option<&[u8]>,
    env: Option<Value>,
) -> Result<Flow, RtError> {
    let fail = |vm: &mut Vm, msg: String| -> Result<Flow, RtError> {
        let m = vm.new_string(&crate::text::to_bytes(&msg))?;
        vm.ensure_stack(base + 2)?;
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
            return fail(
                vm,
                format!(
                    "attempt to load a {kind} chunk (mode is '{}')",
                    crate::text::name(mode)
                ),
            );
        }
    }
    if binary {
        return fail(vm, "attempt to load a binary chunk (not supported)".into());
    }
    // Compiling costs up to about 100 ns a byte (a table of names): one
    // step per byte keeps a step's time bounded.
    vm.charge_steps(source.len())?;
    match super::load_chunk_with_room(vm, source, name, env, Some(call_end)) {
        Ok(f) => {
            vm.stack[base] = f;
            Ok(Flow::Return(1))
        }
        Err(LoadError::Syntax(message, _)) => fail(vm, message),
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
            let kb = vm.heap.mem.used as f64 / 1024.0;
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
            vm.heap.mem.threshold = usize::MAX;
            vm.ret(&a, &[Value::Int(0)])
        }
        b"restart" => {
            vm.gc_stopped = false;
            vm.heap.mem.threshold = vm.heap.mem.used;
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
            let msg = format!("invalid option '{}'", crate::text::lossless(other));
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
    let mut msg = Vec::new();
    for i in 0..a.n.max(1) {
        let piece = vm.check_str(&a, i)?;
        msg.extend_from_slice(&piece);
    }
    if a.n == 1 && msg.first() == Some(&b'@') {
        match &msg[..] {
            b"@on" => vm.warn_on = true,
            b"@off" => vm.warn_on = false,
            _ => {}
        }
    } else {
        vm.warning(&msg);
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
