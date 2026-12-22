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
use crate::heap::{HeldStr, Upval};
use crate::number::{Number, float_to_int, str_to_number};
use crate::stack::StackGuard;
use crate::value::*;
use crate::vm::{Args, Builtin, Flow, RtError, Vm};

/// Bytes a library function builds per step charged.
pub(crate) const BYTES_PER_STEP: usize = 1024;
/// Bytes parsed or decoded per step charged: a byte read that way costs
/// about what ten copied do.
pub(crate) const SCAN_BYTES_PER_STEP: usize = 64;
/// Stack frames looked at per step charged (a traceback, or finding a
/// level), as values copied on the stack are.
pub(crate) const FRAMES_PER_STEP: usize = 16;

/// Continuations of library functions: their state while a call they
/// asked for runs. At most 24 bytes (checked in `vm.rs`), so that asking
/// allocates nothing; a larger state's box is made once and handed along.
#[derive(Debug)]
pub(crate) enum LibCont {
    /// `print` waiting for a `__tostring`.
    Print(Box<base::PrintState>),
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
    /// `math.max` or `math.min` waiting for an `__lt`.
    Best(math::Best),
    /// A table function waiting for a `__len`: its `n` arguments, and the
    /// rest of it, which takes the length.
    Len { n: u32, then: table::AfterLen },
    /// `table.insert`, `remove` or `move` waiting for a metamethod.
    Shift(table::Shift),
    /// `table.unpack` waiting for an `__index`: the element after that
    /// one, counted from 0, of `n`.
    Unpack { next: u32, n: u32 },
    /// `table.concat` waiting for an `__index`.
    Concat(Box<table::Join>),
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
///
/// Every call back from Lua comes through here, so it only dispatches: what
/// it goes on with is out of line (`#[inline(never)]`), and it needs no
/// stack frame of its own.
pub(crate) fn resume(
    vm: &mut Vm,
    cont: LibCont,
    base: usize,
    at: usize,
    n: usize,
) -> Result<Flow, RtError> {
    if n == 0 {
        // Nothing returned is nil to whatever wants a value.
        vm.stack[at] = Value::Nil;
    }
    match cont {
        LibCont::Print(state) => base::print_resume(vm, base, at, n, state),
        LibCont::Ipairs { i } => {
            let v = vm.stack[at];
            if v.is_nil() {
                vm.stack[base] = Value::Nil;
                return Ok(Flow::Return(1));
            }
            vm.stack[base] = Value::Int(i);
            vm.stack[base + 1] = v;
            Ok(Flow::Return(2))
        }
        LibCont::Gsub(state) => strfind::gsub_resume(vm, base, at, n, state),
        LibCont::Format(state) => string::format_resume(vm, at, n, state),
        LibCont::Load(state) => base::load_resume(vm, base, at, n, state),
        LibCont::Best(best) => math::best_resume(vm, base, at, n, best),
        LibCont::Len { n: nargs, then } => {
            table::len_resume(vm, base, vm.stack[at], nargs as usize, then)
        }
        LibCont::Shift(shift) => table::shift_from(vm, base, at, shift),
        LibCont::Unpack { next, n: total } => {
            // The element got is the one before `next`.
            let first = at + 1 - next as usize;
            table::unpack_from(vm, base, first, next, total)
        }
        LibCont::Concat(state) => table::concat_resume(vm, base, vm.stack[at], state),
        LibCont::Pass => truncate(vm, base, at, n, n),
        LibCont::Pairs => truncate(vm, base, at, n, 3),
        LibCont::Truncate(keep) => truncate(vm, base, at, n, keep),
    }
}

/// Returns `keep` values: the first of the `n` results at `at`, then nils.
#[inline(never)]
fn truncate(vm: &mut Vm, base: usize, at: usize, n: usize, keep: usize) -> Result<Flow, RtError> {
    let k = n.min(keep);
    vm.stack.copy_within(at..at + k, base);
    for i in k..keep {
        vm.stack[base + i] = Value::Nil;
    }
    Ok(Flow::Return(keep))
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
    let t = vm.heap.new_table(0, funcs.len() * 2)?;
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
    Syntax(Bytes, bool),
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
        Err(LoadError::Memory) if vm.emergency_collection(call_end) => {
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
    let guard = vm.guard.unwrap_or_else(StackGuard::new);
    let proto = compile(
        source,
        crate::api::chunk_id(name),
        name,
        &mut vm.heap,
        guard,
    )
    .map_err(|e| {
        let CompileError::Syntax(e) = e else {
            return LoadError::Memory;
        };
        let chunkid = crate::api::chunk_id(name);
        let incomplete = e.near.as_deref() == Some("<eof>");
        let mem = &vm.heap.mem;
        let message = match &e.near {
            _ if e.line == 0 => Bytes::copy(mem, e.message.as_bytes()),
            Some(near) => Bytes::formatted(
                mem,
                format_args!("{chunkid}:{}: {} near {}", e.line, e.message, near),
            ),
            None => Bytes::formatted(mem, format_args!("{chunkid}:{}: {}", e.line, e.message)),
        };
        match message {
            Ok(bytes) => LoadError::Syntax(bytes, incomplete),
            Err(_) => LoadError::Memory,
        }
    })?;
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
    /// by the name the calling Lua code used, else where it is found among
    /// the loaded modules. For a method call, `self` is not counted. Out
    /// of line and cold: the error path's size must not decide whether a
    /// check is inlined.
    #[cold]
    #[inline(never)]
    pub(crate) fn arg_error(&self, a: &Args, i: usize, msg: impl std::fmt::Display) -> RtError {
        let text = self.arg_message(self.call_site_name(), Some(a.func), i, msg);
        self.rt_msg(text)
    }

    /// "bad argument #i to 'name' (msg)", as C Lua's `luaL_argerror` words
    /// it: the name the caller used (not counting `self` for a method), or
    /// when the caller gave none, `func`'s name among the loaded modules.
    pub(crate) fn arg_message<'a>(
        &'a self,
        called_as: Option<(crate::proto::NameKind, &'a [u8])>,
        func: Option<NativeRef>,
        i: usize,
        msg: impl std::fmt::Display + 'a,
    ) -> impl std::fmt::Display + 'a {
        std::fmt::from_fn(move |out| {
            let mut pos = i + 1;
            if let Some((crate::proto::NameKind::Method, m)) = called_as {
                pos -= 1;
                if pos == 0 {
                    return write!(
                        out,
                        "calling '{}' on bad self ({msg})",
                        crate::text::quoted_name(m)
                    );
                }
            }
            write!(out, "bad argument #{pos} to '")?;
            match called_as {
                Some((crate::proto::NameKind::Constant, _)) | None => {
                    match func.and_then(|f| self.global_name(f)) {
                        Some(name) => write!(out, "{name}")?,
                        None => out.write_str("?")?,
                    }
                }
                Some((_, n)) => write!(out, "{}", crate::text::quoted_name(n))?,
            }
            write!(out, "' ({msg})")
        })
    }

    /// Where C Lua's messages and tracebacks find a function its caller
    /// did not name: in `_LOADED` in the registry, as "key" for a value
    /// there, or "key.field" for a field of a table there, with a leading
    /// "_G." left out, cut at a zero byte. Raw, keys that are strings, one
    /// level deep. Under two names the first met: C Lua's order is not
    /// fixed either. Every table walked is charged by its slots as work
    /// (see `Arena::work`): `_G` is among them, as big as a script makes
    /// it.
    #[cold]
    #[inline(never)]
    pub(crate) fn global_name(&self, f: NativeRef) -> Option<impl std::fmt::Display + '_> {
        let is_f = |v: Value| matches!(v, Value::Native(n) if n == f);
        let key = self.heap.str_ref(b"_LOADED")?;
        let Value::Table(loaded) = self.raw_get(self.registry_table?, Value::Str(key)) else {
            return None;
        };
        let loaded = self.heap.table(loaded);
        let mut slots = loaded.positions();
        let mut found = None;
        for (k, v) in loaded.entries() {
            let Value::Str(k) = k else { continue };
            if is_f(v) {
                found = Some((self.heap.bytes(k), None));
                break;
            }
            let Value::Table(module) = v else { continue };
            let module = self.heap.table(module);
            slots += module.positions();
            let field = module.entries().find_map(|(field, v)| match field {
                Value::Str(field) if is_f(v) => Some(field),
                _ => None,
            });
            if let Some(field) = field {
                found = Some((self.heap.bytes(k), Some(self.heap.bytes(field))));
                break;
            }
        }
        self.heap
            .strings
            .add_work(slots.saturating_mul(crate::table::SLOT_WORK));
        let (module, field) = found?;
        Some(std::fmt::from_fn(move |out| {
            if module == b"_G"
                && let Some(field) = field
            {
                return write!(out, "{}", crate::text::quoted_name(field));
            }
            write!(
                out,
                "{}",
                crate::text::quoted_name(module.strip_prefix(b"_G.").unwrap_or(module))
            )?;
            if !module.contains(&0)
                && let Some(field) = field
            {
                write!(out, ".{}", crate::text::quoted_name(field))?;
            }
            Ok(())
        }))
    }

    /// "bad argument #i to 'f' (T expected, got U)"; out of line and
    /// cold, as `arg_error`.
    #[cold]
    #[inline(never)]
    pub(crate) fn type_error(&self, a: &Args, i: usize, expected: &str) -> RtError {
        let got = if i >= a.n {
            crate::text::Lossy(b"no value")
        } else {
            self.type_name_of(self.arg(a, i))
        };
        self.arg_error(a, i, format_args!("{expected} expected, got {got}"))
    }

    #[inline]
    pub(crate) fn check_any(&self, a: &Args, i: usize) -> Result<Value, RtError> {
        if i >= a.n {
            return Err(self.arg_error(a, i, "value expected"));
        }
        Ok(self.arg(a, i))
    }

    #[inline]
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

    #[inline]
    pub(crate) fn opt_int(&self, a: &Args, i: usize, default: i64) -> Result<i64, RtError> {
        if self.arg(a, i).is_nil() {
            Ok(default)
        } else {
            self.check_int(a, i)
        }
    }

    /// A number argument, strings converted.
    #[inline]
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
    pub(crate) fn check_str(&self, a: &Args, i: usize) -> Result<HeldStr, RtError> {
        match self.arg(a, i) {
            Value::Str(s) => Ok(self.heap.str(s).held()),
            v @ (Value::Int(_) | Value::Float(_)) => {
                Ok(HeldStr::new(&self.tostring_basic(v).unwrap_or_default()))
            }
            _ => Err(self.type_error(a, i, "string")),
        }
    }

    #[inline]
    pub(crate) fn opt_str(&self, a: &Args, i: usize) -> Result<Option<HeldStr>, RtError> {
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
    #[inline(always)]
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

    /// Finish a library buffer after a callback. Charge the work once
    /// and keep the bytes until the string has its slot.
    fn finish_string(&mut self, out: &[u8]) -> Result<Value, RtError> {
        self.charge_bytes(out.len())?;
        self.or_collect(None, move |vm| vm.new_string(out))
    }
}

pub(crate) use crate::heap::Bytes;

impl Bytes {
    #[inline]
    pub fn reserve(&mut self, vm: &mut Vm, extra: usize) -> Result<(), RtError> {
        if extra > self.data.capacity() - self.data.len() {
            self.grow_for(vm, extra)?;
        }
        Ok(())
    }

    #[inline(never)]
    fn grow_for(&mut self, vm: &mut Vm, extra: usize) -> Result<(), RtError> {
        let need = self.len().checked_add(extra).ok_or_else(RtError::memory)?;
        let buf = &*self;
        let growth = vm.or_collect(None, move |vm| Ok(buf.growth(&vm.heap.mem, need)?))?;
        Ok(self.grow(growth)?)
    }

    #[inline]
    pub fn append(&mut self, vm: &mut Vm, bytes: &[u8]) -> Result<(), RtError> {
        self.reserve(vm, bytes.len())?;
        self.data.extend_from_slice(bytes);
        Ok(())
    }

    #[inline]
    pub fn push(&mut self, vm: &mut Vm, byte: u8) -> Result<(), RtError> {
        self.reserve(vm, 1)?;
        self.data.push(byte);
        Ok(())
    }
}
