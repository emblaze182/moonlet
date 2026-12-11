//! The standard libraries, written against the manual (§6). Library
//! functions get direct access to the state; one that must call Lua
//! returns `Flow::Call` with a continuation, never recursing.

mod base;
mod debug;
mod math;
mod os;
mod pack;
mod pattern;
mod strfind;
mod string;
mod table;
mod utf8;

use crate::api::StdLib;
use crate::compiler::{CompileError, compile};
use crate::heap::Upval;
use crate::number::{Number, float_to_int, str_to_number};
use crate::parser::parse_chunk;
use crate::stack::StackGuard;
use crate::value::*;
use crate::vm::{Args, Builtin, Flow, RtError, Vm};
use std::rc::Rc;

/// Bytes a library function builds per step charged.
pub(crate) const BYTES_PER_STEP: usize = 1024;
/// Bytes parsed or decoded per step charged: a byte read that way costs
/// about what ten copied do.
pub(crate) const SCAN_BYTES_PER_STEP: usize = 64;
/// Stack frames looked at per step charged (a traceback, or finding a
/// level), as values copied on the stack are.
pub(crate) const FRAMES_PER_STEP: usize = 16;

/// Continuations of library functions: their state while a call they
/// asked for runs.
#[derive(Clone, Debug)]
pub(crate) enum LibCont {
    /// `print`: the next argument to write, of `n`, and the text so far.
    Print { next: usize, n: usize, out: Vec<u8> },
    /// `ipairs` iterating through `__index`: the index asked for.
    Ipairs { i: i64 },
    /// Keep at most this many results.
    Truncate(usize),
    /// `pairs` called `__pairs`: its first three results. In C Lua this
    /// call has a continuation, so it may yield.
    Pairs,
    /// Return all results as they are.
    Pass,
    /// `load` waiting for its reader function.
    Load(Box<base::LoadState>),
    /// `string.format` waiting for a `__tostring`.
    Format(Box<string::FormatState>),
    /// `gsub` waiting for its replacement function or `__index`.
    Gsub(Box<strfind::Gsub>),
}

impl LibCont {
    pub(crate) fn values(&self, out: &mut Vec<Value>) {
        match self {
            LibCont::Gsub(g) => g.values(out),
            LibCont::Load(l) => l.values(out),
            _ => {}
        }
    }
}

/// Goes on with a library function after the call it asked for.
pub(crate) fn resume(
    vm: &mut Vm,
    cont: LibCont,
    base: usize,
    at: usize,
    n: usize,
) -> Result<Flow, RtError> {
    match cont {
        LibCont::Print {
            next,
            n: total,
            out,
        } => base::print_resume(vm, base, at, n, next, total, out),
        LibCont::Ipairs { i } => {
            let v = if n > 0 { vm.stack[at] } else { Value::Nil };
            if v.is_nil() {
                vm.stack[base] = Value::Nil;
                return Ok(Flow::Return(1));
            }
            vm.stack[base] = Value::Int(i);
            vm.stack[base + 1] = v;
            Ok(Flow::Return(2))
        }
        LibCont::Gsub(state) => strfind::gsub_resume(vm, base, at, n, state),
        LibCont::Format(state) => string::format_resume(vm, at, n, *state),
        LibCont::Load(state) => base::load_resume(vm, base, at, n, state),
        LibCont::Pass => {
            vm.ensure_stack(base + n + 1)?;
            vm.stack.copy_within(at..at + n, base);
            Ok(Flow::Return(n))
        }
        LibCont::Pairs => resume(vm, LibCont::Truncate(3), base, at, n),
        LibCont::Truncate(keep) => {
            let k = n.min(keep);
            vm.stack.copy_within(at..at + k, base);
            for i in k..keep {
                vm.stack[base + i] = Value::Nil;
            }
            Ok(Flow::Return(keep))
        }
    }
}

/// Opens the base library and those in `libs`.
pub(crate) fn open(vm: &mut Vm, libs: StdLib) -> Result<(), RtError> {
    // The registry, with `_LOADED` for the libraries as they open.
    let registry = vm.heap.new_table(2, 1)?;
    let loaded = vm.heap.new_table(0, 12)?;
    let globals = vm.globals;
    vm.raw_set(registry, Value::Int(2), Value::Table(globals))?;
    set_field(vm, registry, "_LOADED", Value::Table(loaded))?;
    set_field(vm, loaded, "_G", Value::Table(globals))?;
    vm.registry_table = Some(registry);
    base::open(vm)?;
    if libs.contains(StdLib::STRING) {
        string::open(vm)?;
    }
    if libs.contains(StdLib::TABLE) {
        table::open(vm)?;
    }
    if libs.contains(StdLib::MATH) {
        math::open(vm)?;
    }
    if libs.contains(StdLib::COROUTINE) {
        let funcs: [(&'static str, Builtin); 8] = [
            ("create", crate::coro::create),
            ("resume", crate::coro::resume),
            ("yield", crate::coro::yield_),
            ("status", crate::coro::status),
            ("running", crate::coro::running),
            ("wrap", crate::coro::wrap),
            ("isyieldable", crate::coro::isyieldable),
            ("close", crate::coro::close),
        ];
        new_lib(vm, "coroutine", &funcs)?;
    }
    if libs.contains(StdLib::UTF8) {
        utf8::open(vm)?;
    }
    if libs.contains(StdLib::OS) {
        os::open(vm)?;
    }
    if libs.contains(StdLib::DEBUG) {
        debug::open(vm)?;
    }
    Ok(())
}

/// Sets `t[name] = value` for a library table being built.
pub(crate) fn set_field(vm: &mut Vm, t: TableRef, name: &str, value: Value) -> Result<(), RtError> {
    let key = vm.new_string(name.as_bytes())?;
    vm.raw_set(t, key, value)
}

/// A library table of functions, stored as global `name`.
pub(crate) fn new_lib(
    vm: &mut Vm,
    name: &str,
    funcs: &[(&'static str, Builtin)],
) -> Result<TableRef, RtError> {
    let t = vm.heap.new_table(0, funcs.len())?;
    for (fname, f) in funcs {
        let v = vm.builtin_named(std::borrow::Cow::Owned(format!("{name}.{fname}")), *f)?;
        set_field(vm, t, fname, v)?;
    }
    register_lib(vm, name, t)?;
    Ok(t)
}

/// Makes library `t` the global `name` and enters it in the registry's
/// `_LOADED`, as C Lua's `luaL_requiref`.
pub(crate) fn register_lib(vm: &mut Vm, name: &str, t: TableRef) -> Result<(), RtError> {
    let globals = vm.globals;
    set_field(vm, globals, name, Value::Table(t))?;
    if let Some(registry) = vm.registry_table {
        let key = vm.new_string(b"_LOADED")?;
        if let Value::Table(loaded) = vm.raw_get(registry, key) {
            set_field(vm, loaded, name, Value::Table(t))?;
        }
    }
    Ok(())
}

pub(crate) enum LoadError {
    /// The message, and whether the source ended too soon.
    Syntax(String, bool),
    Memory,
}

/// `load_chunk` for a chunk the host or a script loads: out of memory, it
/// collects garbage and compiles again, once, as every other allocation
/// does, the collection paid for as an explicit one is. `call_end` ends
/// the arguments of the library function that loads, as for
/// `Vm::collect_from`; `None` from the host.
pub(crate) fn load_chunk_with_room(
    vm: &mut Vm,
    source: &[u8],
    name: &str,
    env: Option<Value>,
    call_end: Option<usize>,
) -> Result<Value, LoadError> {
    match load_chunk(vm, source, name, env) {
        // Outside a call there is nothing to pay.
        Err(LoadError::Memory) if vm.host_depth == 0 || vm.pay_for_emergency_collection() => {
            vm.collect_from(call_end);
            load_chunk(vm, source, name, env)
        }
        other => other,
    }
}

/// Compiles `source` into a function whose `_ENV` is `env` (the globals
/// when `None`).
pub(crate) fn load_chunk(
    vm: &mut Vm,
    source: &[u8],
    name: &str,
    env: Option<Value>,
) -> Result<Value, LoadError> {
    let chunkid = crate::api::chunk_id(name);
    let guard = vm.guard.unwrap_or_else(StackGuard::new);
    let syntax = |e: crate::lexer::SyntaxError| {
        let incomplete = e.near.as_deref() == Some("<eof>");
        let message = match e.near {
            _ if e.line == 0 => e.message,
            Some(near) => format!("{chunkid}:{}: {} near {}", e.line, e.message, near),
            None => format!("{chunkid}:{}: {}", e.line, e.message),
        };
        LoadError::Syntax(message, incomplete)
    };
    let memory = vm.heap.mem.limit.saturating_sub(vm.heap.mem.total());
    let (block, ends) = parse_chunk(source, guard, memory).map_err(|e| {
        if e.is_out_of_memory() {
            LoadError::Memory
        } else {
            syntax(e)
        }
    })?;
    let proto = compile(
        &block,
        ends,
        Rc::from(chunkid.as_str()),
        Rc::from(name),
        &mut vm.heap,
        guard,
    )
    .map_err(|e| match e {
        CompileError::Syntax(e) => syntax(e),
        CompileError::Memory => LoadError::Memory,
    })?;
    drop(block);
    let env = env.unwrap_or(Value::Table(vm.globals));
    let up = vm
        .heap
        .new_upval(Upval::Closed(env))
        .map_err(|_| LoadError::Memory)?;
    let c = vm
        .heap
        .new_closure(proto, std::rc::Rc::from([up]))
        .map_err(|_| LoadError::Memory)?;
    Ok(Value::Closure(c))
}

// ---- argument helpers ----

impl Vm {
    #[inline]
    pub(crate) fn arg(&self, a: &Args, i: usize) -> Value {
        if i < a.n {
            self.stack[a.base + i]
        } else {
            Value::Nil
        }
    }

    /// "bad argument #i to 'f' (msg)", naming the function as C Lua does:
    /// by the name the calling Lua code used, else by its library name.
    /// For a method call, `self` is not counted.
    pub(crate) fn arg_error(&self, a: &Args, i: usize, msg: impl std::fmt::Display) -> RtError {
        let text = self.arg_message(
            self.call_site_name(),
            &self.heap.native(a.func).name,
            i,
            msg,
        );
        self.rt_msg(text)
    }

    /// "bad argument #i to 'name' (msg)", as C Lua's `luaL_argerror` words
    /// it: the name the caller used (not counting `self` for a method), or
    /// the function's own name when the caller gave none.
    pub(crate) fn arg_message(
        &self,
        called_as: Option<crate::proto::VarInfo>,
        own_name: &str,
        i: usize,
        msg: impl std::fmt::Display,
    ) -> String {
        let mut pos = i + 1;
        let name = match called_as {
            Some(crate::proto::VarInfo::Method(m)) => {
                pos -= 1;
                let m = crate::text::name(&m);
                if pos == 0 {
                    return format!("calling '{m}' on bad self ({msg})");
                }
                m
            }
            Some(
                crate::proto::VarInfo::Global(n)
                | crate::proto::VarInfo::Field(n)
                | crate::proto::VarInfo::Local(n)
                | crate::proto::VarInfo::Upvalue(n),
            ) => crate::text::name(&n),
            Some(crate::proto::VarInfo::ForIterator) => "for iterator".to_string(),
            _ => own_name.to_string(),
        };
        format!("bad argument #{pos} to '{name}' ({msg})")
    }

    /// "bad argument #i to 'f' (T expected, got U)".
    pub(crate) fn type_error(&self, a: &Args, i: usize, expected: &str) -> RtError {
        let got = if i >= a.n {
            "no value".to_string()
        } else {
            self.type_name_of(self.arg(a, i))
        };
        self.arg_error(a, i, format!("{expected} expected, got {got}"))
    }

    pub(crate) fn check_any(&self, a: &Args, i: usize) -> Result<Value, RtError> {
        if i >= a.n {
            return Err(self.arg_error(a, i, "value expected"));
        }
        Ok(self.arg(a, i))
    }

    pub(crate) fn check_table(&self, a: &Args, i: usize) -> Result<TableRef, RtError> {
        match self.arg(a, i) {
            Value::Table(t) => Ok(t),
            _ => Err(self.type_error(a, i, "table")),
        }
    }

    /// An integer argument: integers, floats with an integer value, and
    /// strings that convert to one.
    pub(crate) fn check_int(&self, a: &Args, i: usize) -> Result<i64, RtError> {
        match self.to_number(self.arg(a, i)) {
            Some(Value::Int(n)) => Ok(n),
            Some(Value::Float(f)) => match float_to_int(f) {
                Some(n) => Ok(n),
                None => Err(self.arg_error(a, i, "number has no integer representation")),
            },
            _ => Err(self.type_error(a, i, "number")),
        }
    }

    pub(crate) fn opt_int(&self, a: &Args, i: usize, default: i64) -> Result<i64, RtError> {
        if self.arg(a, i).is_nil() {
            Ok(default)
        } else {
            self.check_int(a, i)
        }
    }

    /// A number argument, strings converted.
    pub(crate) fn check_number(&self, a: &Args, i: usize) -> Result<Value, RtError> {
        match self.to_number(self.arg(a, i)) {
            Some(v) => Ok(v),
            None => Err(self.type_error(a, i, "number")),
        }
    }

    pub(crate) fn check_float(&self, a: &Args, i: usize) -> Result<f64, RtError> {
        Ok(match self.check_number(a, i)? {
            Value::Int(n) => n as f64,
            Value::Float(f) => f,
            _ => 0.0,
        })
    }

    /// A string argument; numbers are converted.
    pub(crate) fn check_str(&self, a: &Args, i: usize) -> Result<Rc<[u8]>, RtError> {
        match self.arg(a, i) {
            Value::Str(s) => Ok(self.heap.str(s).bytes.clone()),
            v @ (Value::Int(_) | Value::Float(_)) => {
                Ok(Rc::from(self.tostring_basic(v).unwrap_or_default()))
            }
            _ => Err(self.type_error(a, i, "string")),
        }
    }

    pub(crate) fn opt_str(&self, a: &Args, i: usize) -> Result<Option<Rc<[u8]>>, RtError> {
        if self.arg(a, i).is_nil() {
            Ok(None)
        } else {
            self.check_str(a, i).map(Some)
        }
    }

    /// A value as a number: numbers, and strings that convert. A string's
    /// bytes are counted as parsed (see `Arena::work`).
    pub(crate) fn to_number(&self, v: Value) -> Option<Value> {
        match v {
            Value::Int(_) | Value::Float(_) => Some(v),
            Value::Str(s) => match str_to_number({
                let bytes = self.heap.bytes(s);
                self.heap
                    .strings
                    .add_work(bytes.len() * (BYTES_PER_STEP / SCAN_BYTES_PER_STEP));
                bytes
            }) {
                Some(Number::Int(i)) => Some(Value::Int(i)),
                Some(Number::Float(f)) => Some(Value::Float(f)),
                None => None,
            },
            _ => None,
        }
    }

    /// Puts `results` from the arguments' base and returns them.
    pub(crate) fn ret(&mut self, a: &Args, results: &[Value]) -> Result<Flow, RtError> {
        self.ensure_stack(a.base + results.len() + 1)?;
        for (i, v) in results.iter().enumerate() {
            self.stack[a.base + i] = *v;
        }
        Ok(Flow::Return(results.len()))
    }

    /// Charges building `bytes` bytes against the step limit: one step per
    /// KB, about what ten instructions cost, so a step stays bounded in
    /// time and a memory limit is still reached before a step limit.
    pub(crate) fn charge_bytes(&mut self, bytes: usize) -> Result<(), RtError> {
        self.charge_steps(bytes / BYTES_PER_STEP)
    }

    /// Charges looking at the frames down to `level` of a thread `depth`
    /// frames deep (see `FRAMES_PER_STEP`): a stack 200,000 frames deep
    /// would otherwise make each walk of it cost as little as a shallow
    /// one.
    #[inline]
    pub(crate) fn charge_frames(&mut self, level: usize, depth: usize) -> Result<(), RtError> {
        // Most walks are short and cost nothing more than the call.
        if level < FRAMES_PER_STEP {
            return Ok(());
        }
        self.charge_steps(level.min(depth) / FRAMES_PER_STEP)
    }

    /// Charges parsing or decoding `bytes` bytes (see `SCAN_BYTES_PER_STEP`).
    pub(crate) fn charge_scan(&mut self, bytes: usize) -> Result<(), RtError> {
        self.charge_steps(bytes / SCAN_BYTES_PER_STEP)
    }

    /// Charges the long strings read through since the last charge (see
    /// `Arena::work`), once there is a step's worth.
    #[inline]
    pub(crate) fn charge_string_work(&mut self) -> Result<(), RtError> {
        if self.heap.strings.work.get() >= BYTES_PER_STEP {
            self.charge_steps(0)?;
        }
        Ok(())
    }

    /// The steps left before the step limit, for work that counts its own
    /// steps (pattern matching): a slice's end is not a limit to it.
    pub(crate) fn step_budget(&self) -> i64 {
        self.steps.saturating_add(self.slack)
    }

    /// Takes back what is left of `step_budget` after such work.
    pub(crate) fn set_step_budget(&mut self, left: i64) {
        self.steps = left.saturating_sub(self.slack);
    }

    /// Charges library work against the step limit.
    #[inline]
    pub(crate) fn charge_steps(&mut self, n: usize) -> Result<(), RtError> {
        // With the long strings read through meanwhile.
        let work = self.heap.strings.work.replace(0);
        let n = n.saturating_add(work / BYTES_PER_STEP);
        self.heap.strings.work.set(work % BYTES_PER_STEP);
        self.steps = self.steps.saturating_sub(n as i64);
        // Within the slack, a slice ends: the driver pauses at the next
        // instruction, not in the middle of this one.
        if self.steps < -self.slack {
            return Err(RtError::steps());
        }
        Ok(())
    }

    /// Fails with a memory error if `bytes` more would pass the limit; for
    /// library functions to check before they build something large.
    pub(crate) fn check_room(&self, bytes: usize) -> Result<(), RtError> {
        if self.heap.mem.total().saturating_add(bytes) > self.heap.mem.limit {
            return Err(RtError::memory());
        }
        Ok(())
    }
}
