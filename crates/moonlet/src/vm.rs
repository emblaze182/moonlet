//! The virtual machine: one loop that runs Lua functions on its own stack
//! of frames, never recursing on the Rust stack for Lua calls.

use crate::heap::{Ephemerons, Heap, Mem, MemoryError, Native, NativeKind, Phase, Upval};
use crate::number::*;
use crate::proto::*;
use crate::table::KeyError;
use crate::value::*;
use std::rc::Rc;

/// The most stack slots one state may use.
pub(crate) const MAX_STACK: usize = 1_000_000;
/// The most frames, Lua and native.
pub(crate) const MAX_FRAMES: usize = 200_000;
/// How far past those limits a message handler may go, as C Lua's
/// `ERRORSTACKSIZE`: so that `xpcall(f, debug.traceback)` can still make
/// its traceback after a stack overflow.
const HANDLER_FRAMES: usize = 200;
const HANDLER_SLOTS: usize = 1000;
/// Results copied per step charged, past the first ones: a call that
/// returns many values costs what copying them does (as `table.unpack`).
const VALUES_PER_STEP: usize = 16;
/// Slots kept free above a frame's registers for metamethod calls.
const EXTRA: usize = 8;
/// Units of the collector's automatic work (about one object or slot
/// looked at each) per step charged: with the default settings about one
/// step per small table allocated.
const GC_UNITS_PER_STEP: usize = 64;
/// The registers of a running Lua frame, as an array: any register number
/// (a `u8`, plus at most 16) indexes it in bounds by its type, so the
/// compiler checks nothing. The stack always has this much room above the
/// top Lua frame's base.
pub(crate) const WINDOW: usize = 256 + 16;
/// Slots a library function may use without asking.
pub(crate) const MIN_NATIVE_STACK: usize = 20;
/// The closer starts two slots above the registers. A vararg
/// closer can move its base past both arguments too.
const CLOSE_ROOM: usize = 4 + WINDOW;

/// When trimming, even an outer function can have registers past the
/// live top. Its base is at most the slot of its last open variable.
pub(crate) fn close_top(tbc: &[usize]) -> usize {
    tbc.last()
        .map_or(0, |slot| slot + u8::MAX as usize + CLOSE_ROOM)
}

/// How long an `__index` or `__newindex` chain may be.
const MAX_META_CHAIN: usize = 2000;
/// Short strings can follow this many `__index` links without extra
/// steps. Integers get one free link. Longer chains pay for every link.
const FAST_INDEX_CHAIN: usize = 8;
/// The bytes allocated between two steps of the collector.
const STEP_BYTES: usize = 8 << 10;

/// The units of collection work (about a value traced or a slot swept
/// each) that pay for `debt` bytes allocated: half a unit per byte at the
/// default speed of 100, which finishes a cycle long before the heap has
/// doubled again.
fn step_units(debt: usize, stepmul: u32) -> usize {
    let units = debt as u128 * u128::from(stepmul.max(1)) / 200;
    units.clamp(1, usize::MAX as u128) as usize
}
/// Nested calls from host code into Lua.
pub(crate) const MAX_HOST_DEPTH: u32 = 200;

/// A library function of the engine.
pub(crate) type Builtin = fn(&mut Vm, Args) -> Result<Flow, RtError>;

/// A library function's arguments: `n` values from `base` on the stack.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Args {
    pub base: usize,
    pub n: usize,
    /// The function itself, for one that keeps values (`upvals`).
    pub func: NativeRef,
}

/// What a library function asks for when it is done: almost always to
/// return `n` values, or to call a function (`Vm::call_then`). Anything
/// else it asks for it puts in `Vm::request` first (`Vm::ask`). So this,
/// or an error, fits in two registers.
pub(crate) enum Flow {
    /// It returns `n` values, put from `Args::base` on.
    Return(usize),
    /// Call the function in this slot with the values after it up to the
    /// top, then go on with `Vm::then` and the results.
    Call(usize),
    /// What `Vm::request` holds.
    Request,
}

/// What a library function asks for besides returning and calling.
pub(crate) enum Request {
    /// Resume a coroutine with the `n` arguments from `base` on.
    Resume {
        co: ThreadRef,
        base: usize,
        n: usize,
        wrap: bool,
    },
    /// Yield the `n` values from `base` on to the resumer.
    Yield { base: usize, n: usize },
    /// Close this coroutine (`coroutine.close`).
    Close { co: ThreadRef },
}

/// A library function waiting for a call it asked for. Its state is data,
/// so the collector sees the values it holds.
#[derive(Debug)]
pub(crate) enum Cont {
    /// `pcall`: results become `true, ...`; an error `false, error`.
    Pcall,
    /// `xpcall`: as `pcall`, with a handler for errors.
    Xpcall { handler: Value },
    /// The handler of the `xpcall` at continuation `depth` runs where
    /// the error happened. Its result follows `false`.
    Handler {
        depth: u32,
        raised_by: Option<NativeRef>,
    },
    /// `tostring` called `__tostring`: the result must be a string.
    Tostring,
    /// A finalizer (`__gc`) is running; when it returns, or fails (its
    /// error becomes a warning), the next one runs, then the code it
    /// interrupted goes on.
    Finalize,
    /// An error raised by the closer has the same catcher below this frame.
    Unwind(Catcher),
    /// The place of a continuation that is running (taken out meanwhile).
    Running,
    /// `coroutine.resume` waiting for the coroutine: `true, ...` or
    /// `false, error` arrive from it.
    Resume,
    /// A `coroutine.wrap` function waiting: its results are those after
    /// the first.
    Wrap,
    /// `coroutine.yield` waiting for the next resume.
    Yield,
    /// A library continuation with its own state.
    Lib(crate::stdlib::LibCont),
    /// Stands in for a library function whose call hook runs: then it is
    /// called, with its `nargs` arguments.
    HookCall { nargs: usize },
    /// Stands in for a library function whose return hook runs: then its
    /// `n` results go to its caller.
    HookRet { n: usize },
    /// Stands in for the library function whose error killed the
    /// coroutine, which keeps its frames as they were, as C Lua's does,
    /// for `debug.traceback` and the like. It never runs again.
    Raised,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Catcher {
    Xpcall(u32),
    Protected,
    Coroutine,
}

/// The host's function for warnings.
pub(crate) type WarnFn = Rc<dyn Fn(&str)>;

/// An error on its way to a `pcall` or to the host. One pointer, so that
/// every function that may fail returns its result in registers, not
/// through memory; what it holds is boxed, an allocation only when an
/// error is raised.
#[derive(Debug)]
pub(crate) struct RtError(pub(crate) Box<Raised>);

/// What an error holds.
#[derive(Debug)]
pub(crate) enum Raised {
    /// A Lua error value.
    Value(Value),
    /// A message, position included, not yet made a Lua string.
    Msg(String),
    Formatted(Box<crate::heap::Bytes>),
    /// Out of the memory the state may use.
    Memory,
    /// Out of steps; `pcall` does not catch this.
    Steps,
    /// An error a host function returned (boxed again: it is large, and
    /// the common errors stay small).
    Host(Box<crate::Error>),
    /// The result of the handler, on its way to the `xpcall` at
    /// continuation `depth`.
    Handled {
        depth: usize,
        value: Value,
    },
    /// Not an error: a suspended coroutine is being closed, and its
    /// to-be-closed variables get nil.
    Closing,
}

/// The constructors run only when an error is raised: cold, so that what
/// calls them keeps its fast path small.
impl RtError {
    #[cold]
    pub(crate) fn value(v: Value) -> RtError {
        RtError(Box::new(Raised::Value(v)))
    }
    #[cold]
    pub(crate) fn msg(m: String) -> RtError {
        RtError(Box::new(Raised::Msg(m)))
    }
    #[cold]
    pub(crate) fn memory() -> RtError {
        RtError(Box::new(Raised::Memory))
    }
    #[cold]
    pub(crate) fn steps() -> RtError {
        RtError(Box::new(Raised::Steps))
    }
    #[cold]
    pub(crate) fn host(e: crate::Error) -> RtError {
        RtError(Box::new(Raised::Host(Box::new(e))))
    }
    #[cold]
    pub(crate) fn handled(depth: usize, value: Value) -> RtError {
        RtError(Box::new(Raised::Handled { depth, value }))
    }
    #[cold]
    pub(crate) fn closing() -> RtError {
        RtError(Box::new(Raised::Closing))
    }

    /// The value this error holds, for the collector.
    pub(crate) fn values(&self, out: &mut Vec<Value>) {
        if let Raised::Value(v) | Raised::Handled { value: v, .. } = &*self.0 {
            out.push(*v);
        }
    }
}

impl From<MemoryError> for RtError {
    fn from(_: MemoryError) -> Self {
        RtError::memory()
    }
}

/// What to do with a returning function's results, past moving them to
/// its function slot.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Ret {
    /// A call: they stay, adjusted to what the caller wanted.
    Values,
    /// A metamethod: the first result goes to this stack slot.
    Store(usize),
    /// A comparison metamethod: unless its truth is `k`, the caller skips
    /// its next instruction.
    Cond { k: bool },
    /// `__newindex`, `__close`: nothing.
    Discard,
    /// A finalizer: nothing, the top as it was.
    Finalizer { top: u32, oldpc: u32 },
    /// A `__close` called by a `Close` or `Return`: nothing, and the caller
    /// does that instruction again (for the next variable, or to go on),
    /// with the top as it was (a `return f()` counts its results up to
    /// it). Until then its position is past the instruction, so a
    /// traceback shows the instruction and names the call "metamethod
    /// 'close'".
    Again { top: u32 },
    /// `__concat` in the middle of a concatenation of `R[b..b+total]` into
    /// `R[a]`, all absolute slots.
    Concat { a: u32, b: u32, total: u32 },
    /// A hook for `event` (see `hook.rs`): nothing, the top as it was,
    /// and the frame it was about goes on. `ftransfer` and `ntransfer`
    /// are that frame's for `getinfo`'s "r" meanwhile.
    Hook {
        top: u32,
        event: u8,
        ftransfer: u32,
        ntransfer: u32,
    },
}

pub(crate) enum Kind {
    /// A Lua function. The frame holds no reference count: the loop takes
    /// the prototype from the closure when it enters the frame.
    /// `tail`: it took its caller's place by a tail call, so a traceback
    /// gives it no name and says "(...tail calls...)", as C Lua does.
    Lua {
        closure: ClosureRef,
        /// The varargs below `base`; until a vararg function's first
        /// instruction (`VarargPrep`) has run, the count of its arguments.
        nvarargs: u32,
        tail: bool,
    },
    /// A library function waiting for the results of the call at `at`.
    /// Its state is the matching entry of `Vm::conts`, so a frame is plain
    /// data with nothing to drop.
    Cont { at: u32 },
    /// Where the host called in; its results go back to the host.
    Boundary,
    /// The bottom of a coroutine: its function is at slot 1, and when it
    /// returns the coroutine is done.
    CoBase,
}

pub(crate) struct Frame {
    /// The function's slot; its results go here.
    pub func: usize,
    pub base: usize,
    /// Next instruction in a Lua frame. In a continuation or coroutine
    /// base, the slot of a call still to make, or zero once started.
    pub pc: usize,
    /// Results the caller wants; -1 for all.
    pub nres: i32,
    /// What this frame and those below it on its thread are inside of.
    pub guards: Guards,
    pub ret: Ret,
    pub kind: Kind,
}

/// Of a frame and those below it on its thread: whether any is a host
/// boundary, runs a finalizer, or is a library function that, in C Lua,
/// calls Lua with no continuation. Each stops a `coroutine.yield`; so the
/// question costs one look at the top frame, not a walk down. Only
/// whether a count is zero matters, so they saturate.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Guards {
    /// Host boundaries. A pausable call does not pause above one either.
    pub boundaries: u8,
    /// Finalizers running. Nor does it pause above one.
    pub finalizers: u8,
    /// Library functions such as `table.sort`, `gsub` or `tostring`
    /// waiting for Lua they called. A pausable call may pause above
    /// them: moonlet keeps no Rust stack there.
    pub c_calls: u8,
    /// A hook and a message handler may both be active.
    pub flags: u8,
}

impl Guards {
    pub const HOOK: u8 = 1;
    const HANDLER: u8 = 2;

    /// The counts of a frame pushed on top of these, for a host boundary
    /// or a continuation.
    fn with(self, boundary: bool, cont: Option<&Cont>) -> Guards {
        Guards {
            boundaries: self.boundaries.saturating_add(u8::from(boundary)),
            finalizers: self
                .finalizers
                .saturating_add(u8::from(matches!(cont, Some(Cont::Finalize)))),
            c_calls: self
                .c_calls
                .saturating_add(u8::from(cont.is_some_and(|c| !c.lets_yield()))),
            flags: self.flags,
        }
    }

    /// Whether a coroutine may yield from here.
    pub(crate) fn yieldable(self) -> bool {
        self.boundaries == 0 && self.finalizers == 0 && self.c_calls == 0
    }

    /// Whether a pausable call may pause here.
    pub(crate) fn pausable(self) -> bool {
        self.boundaries == 0 && self.finalizers == 0
    }
}

impl Cont {
    /// Whether the call this continuation waits for may yield, as in
    /// C Lua 5.4: through `pcall`, `xpcall` and `__pairs`, which C Lua
    /// gives continuations; not through other library functions that call
    /// Lua (`table.sort`, `gsub`, `tostring`, ...), a message handler, or
    /// a `__close` that runs while an error unwinds. The others never see
    /// a yield from their own thread.
    fn lets_yield(&self) -> bool {
        match self {
            Cont::Pcall | Cont::Xpcall { .. } => true,
            Cont::Lib(crate::stdlib::LibCont::Pairs) => true,
            Cont::Lib(_) | Cont::Handler { .. } | Cont::Tostring | Cont::Finalize => false,
            Cont::HookCall { .. } | Cont::HookRet { .. } | Cont::Raised => false,
            // A `__close` while `pcall` unwinds an error may yield, as in
            // C Lua 5.4.
            Cont::Unwind(_) => true,
            Cont::Running | Cont::Resume | Cont::Wrap | Cont::Yield => true,
        }
    }
}

/// What follows an instruction of the slow path.
#[derive(PartialEq, Eq)]
enum Next {
    /// The frame goes on, at its `pc`.
    Stay,
    /// Another frame is on top now.
    Switch,
    /// A host function is to be called.
    Host,
    /// The frame loop has a concatenation to resume or a slice to end.
    Dispatch,
}

impl Next {
    /// What follows a call made by the slow path.
    fn after(c: Called) -> Next {
        match c {
            Called::Done => Next::Stay,
            Called::Host => Next::Host,
            Called::Lua => Next::Switch,
        }
    }
}

/// How a call went. As wide as an error, so that either fits in two
/// registers.
#[repr(usize)]
pub(crate) enum Called {
    /// Run the frame now on top.
    Lua,
    /// Done already: the results are in place.
    Done,
    /// The host's function must be called: leave the loop.
    Host,
}

/// Why the loop stopped.
pub(crate) enum Exit {
    /// The boundary frame on top has its results from `func` to `top`.
    Done,
    /// A host function is to be called (`Vm::pending`).
    HostCall,
}

/// A host function call the driver is to make.
pub(crate) struct Pending {
    pub func: usize,
    pub nargs: usize,
    pub nres: i32,
    pub ret: Ret,
    pub native: NativeRef,
}

/// Metamethod names, interned once and kept alive.
#[derive(Clone, Copy)]
pub(crate) enum Event {
    Index,
    NewIndex,
    Call,
    Eq,
    Lt,
    Le,
    Len,
    Unm,
    BNot,
    Concat,
    Close,
    Name,
    Tostring,
    Metatable,
    Pairs,
}

const EVENTS: [&str; 15] = [
    "__index",
    "__newindex",
    "__call",
    "__eq",
    "__lt",
    "__le",
    "__len",
    "__unm",
    "__bnot",
    "__concat",
    "__close",
    "__name",
    "__tostring",
    "__metatable",
    "__pairs",
];

/// The state of the engine. In memory in this order (`repr(C)`), so that
/// no field added or taken away moves those the hot loop reads or those a
/// switch between threads exchanges, the first ten: ARM loads 16 bytes at
/// once only from an offset that is a multiple of 16, and a pair of
/// registers only from one up to 504.
#[repr(C)]
pub(crate) struct Vm {
    pub stack: Vec<Value>,
    /// The first free slot after a multiple-value result.
    pub top: usize,
    pub frames: Vec<Frame>,
    /// Steps left for the current call from the host.
    pub steps: i64,
    /// The state of each continuation frame, in the same order.
    pub(crate) conts: Vec<Cont>,
    /// Open upvalues by stack slot, ascending.
    pub(crate) open_upvals: Vec<(usize, UpvalRef)>,
    /// Slots of to-be-closed variables, ascending.
    pub(crate) tbc: Vec<usize>,
    /// Errors waiting while a `__close` runs (one per
    /// `Cont::Unwind` frame).
    pub(crate) unwinding: Vec<RtError>,
    /// A concatenation waiting for its `__concat` result: (a, b, total).
    pub(crate) concat_pending: Option<(usize, usize, usize)>,
    /// The running thread's hook (see `hook.rs`).
    pub hook: crate::hook::Hook,
    /// The running thread's id (0: the main thread).
    pub(crate) current: u32,
    pub heap: Heap,
    /// The state of each thread that is not running, at its `Info::home`;
    /// the running thread's place there is empty. A switch exchanges the
    /// state in the VM with the next thread's and the two places, no more.
    pub(crate) saved: Vec<crate::coro::Saved>,
    /// Status and object of every thread, by id.
    pub(crate) info: Vec<crate::coro::Info>,
    /// Ids of collected threads, to use again.
    pub(crate) free_ids: Vec<u32>,
    /// The threads waiting for the one they resumed, innermost last.
    pub(crate) resume_chain: Vec<u32>,
    pub globals: TableRef,
    pub string_meta: Option<TableRef>,
    /// The metatables of the other basic types, which only
    /// `debug.setmetatable` sets: nil, booleans, numbers, functions and
    /// threads, in that order.
    pub basic_metas: [Option<TableRef>; 5],
    /// Values the host holds handles to; `None` slots are free.
    pub roots: Vec<Option<Value>>,
    pub free_roots: Vec<u32>,
    /// Kept alive for the engine itself (loaded libraries and the like).
    pub registry: Vec<Value>,
    /// The registry as `debug.getregistry` gives it, as C Lua's: the main
    /// thread at 1, the globals at 2, and `_LOADED`, the libraries by name.
    pub registry_table: Option<TableRef>,
    events: Vec<StrRef>,
    arith_events: Vec<StrRef>,
    memory_message: StrRef,
    pub step_limit: Option<u64>,
    pub pending: Option<Pending>,
    /// The current host call's thread and first free slot. Zero means no call.
    pub(crate) host_floor: (u32, u32),
    pub host_depth: u32,
    /// An error being handled (for `xpcall`), kept alive.
    pub error_slot: Value,
    /// A message handler is being started (its frame is not there yet):
    /// it may use the room past the limits.
    starting_handler: bool,
    /// The memory error on its way has had its second try (`or_collect`):
    /// what it goes through on its way out gives it no other.
    no_retry: bool,
    pub guard: Option<crate::stack::StackGuard>,
    /// Lua functions the embedding API keeps for itself.
    pub helpers: Vec<Option<Value>>,
    /// The state of `math.random`.
    pub random: [u64; 4],
    /// When the os library opened, for `os.clock`.
    pub started: Option<std::time::Instant>,
    /// The library function that raised the error being handled, if one did.
    raised_by: Option<NativeRef>,
    /// The collector mode `collectgarbage` was last given.
    pub gc_generational: bool,
    /// `collectgarbage("stop")`: no automatic steps until a restart.
    pub gc_stopped: bool,
    /// `Lua::close` has run: no more calls, and no more tables registered
    /// for finalization.
    pub closed: bool,
    /// Steps past `steps` before the step limit: while a pausable call
    /// runs a slice, `steps` counts the slice down.
    pub slack: i64,
    /// The thread of the pausable call that runs a slice now.
    pub pause_thread: Option<u32>,
    /// The thread the host is resuming (a paused one may go on).
    pub resuming_call: Option<u32>,
    /// Set when the call paused, for the host to see.
    pub paused: bool,
    /// The slice of steps the next call from the host may run before it
    /// pauses (a pausable call's `resume`).
    pub slice: Option<u64>,
    /// Whether `warn` messages reach the host (`@on`, `@off`).
    pub warn_on: bool,
    /// Where warnings go: the host's function, if it set one.
    pub warn_fn: Option<WarnFn>,
    /// What the library function that returned `Flow::Request` asks for;
    /// taken at once by the call that ran it.
    pub(crate) request: Option<Request>,
    /// What the library function that returned `Flow::Call` goes on with;
    /// taken at once, as `request` is, and `Running` otherwise.
    then: Cont,
    pub(crate) host: std::rc::Weak<crate::api::Inner>,
    next_root: usize,
    ephemerons: Ephemerons,
}

const _: () = {
    assert!(std::mem::offset_of!(Vm, stack) % 16 == 0);
    assert!(std::mem::offset_of!(Vm, frames) % 16 == 0);
};

/// The metamethod event an instruction calls, when it calls one.
pub(crate) fn meta_event(op: &Op) -> Option<&'static str> {
    Some(match op {
        Op::GetTable { .. } | Op::GetTabUp { .. } | Op::Method { .. } => "index",
        Op::SetTable { .. } | Op::SetTabUp { .. } => "newindex",
        Op::Add { .. } | Op::AddK { .. } | Op::AddI { .. } => "add",
        Op::Sub { .. } | Op::SubK { .. } | Op::SubI { .. } => "sub",
        Op::Mul { .. } | Op::MulK { .. } => "mul",
        Op::Div { .. } | Op::DivK { .. } => "div",
        Op::Mod { .. } | Op::ModK { .. } => "mod",
        Op::IDiv { .. } | Op::IDivK { .. } => "idiv",
        Op::BAnd { .. } | Op::BAndK { .. } => "band",
        Op::BOr { .. } | Op::BOrK { .. } => "bor",
        Op::BXor { .. } | Op::BXorK { .. } => "bxor",
        Op::Shl { .. } | Op::ShlK { .. } => "shl",
        Op::Shr { .. } | Op::ShrK { .. } => "shr",
        Op::Arith { op, .. } | Op::ArithK { op, .. } => &op.event()[2..],
        Op::Unary {
            op: UnaryOp::Neg, ..
        } => "unm",
        Op::Unary {
            op: UnaryOp::BNot, ..
        } => "bnot",
        Op::Unary {
            op: UnaryOp::Len, ..
        } => "len",
        Op::Concat { .. } => "concat",
        Op::Eq { .. } | Op::EqI { .. } => "eq",
        Op::Lt { .. } | Op::LtI { .. } | Op::GtI { .. } => "lt",
        Op::Le { .. } | Op::LeI { .. } | Op::GeI { .. } => "le",
        Op::Close { .. } | Op::Return { .. } => "close",
        _ => return None,
    })
}

/// An RK operand in a frame's register window.
#[inline(always)]
fn rkw(regs: &[Value; WINDOW], consts: &[Value], x: u16) -> Value {
    if x < RK_CONST {
        regs[x as usize]
    } else {
        consts[(x - RK_CONST) as usize]
    }
}

#[inline(always)]
fn rk(stack: &[Value], base: usize, consts: &[Value], x: u16) -> Value {
    if x < RK_CONST {
        stack[base + x as usize]
    } else {
        consts[(x - RK_CONST) as usize]
    }
}

impl Mem {
    #[inline]
    pub(crate) fn pop_cont(&mut self, conts: &mut Vec<Cont>) {
        if let Some(cont) = conts.pop() {
            self.release(cont.owned());
        }
    }

    /// The Lua loop pushes directly only when it already has room.
    #[inline(always)]
    pub(crate) fn push_frame(
        &mut self,
        frames: &mut Vec<Frame>,
        frame: Frame,
    ) -> Result<(), MemoryError> {
        if frames.len() == frames.capacity() {
            self.grow_frames(frames, None, 1)?;
        }
        frames.push(frame);
        Ok(())
    }

    #[cold]
    pub(crate) fn grow_frames(
        &mut self,
        frames: &mut Vec<Frame>,
        conts: Option<&mut Vec<Cont>>,
        needed: usize,
    ) -> Result<(), MemoryError> {
        let more = if frames.len() + needed > frames.capacity() {
            frames.capacity().max(4)
        } else {
            0
        };
        let full = conts.filter(|c| c.len() == c.capacity());
        // A coroutine waiting in yield often needs just one continuation.
        let extra = full.as_ref().map_or(0, |c| c.len().max(1));
        self.charge_thread(more * size_of::<Frame>() + extra * size_of::<Cont>())?;
        if more > 0 {
            frames.reserve_exact(frames.capacity() + more - frames.len());
        }
        if let Some(c) = full {
            c.reserve_exact(extra);
        }
        Ok(())
    }

    #[cold]
    pub(crate) fn grow_thread(&mut self, len: usize, size: usize) -> Result<usize, MemoryError> {
        let more = len.max(4);
        self.charge_thread(more * size)?;
        Ok(more)
    }
}

impl Vm {
    pub(crate) fn new() -> Result<Vm, MemoryError> {
        let mut heap = Heap::new();
        let globals = heap.new_table(0, 32)?;
        let mut events = Vec::new();
        for e in EVENTS {
            events.push(heap.new_str(e.as_bytes())?);
        }
        let mut arith_events = Vec::new();
        for op in [
            ArithOp::Add,
            ArithOp::Sub,
            ArithOp::Mul,
            ArithOp::Div,
            ArithOp::IDiv,
            ArithOp::Mod,
            ArithOp::Pow,
            ArithOp::BAnd,
            ArithOp::BOr,
            ArithOp::BXor,
            ArithOp::Shl,
            ArithOp::Shr,
        ] {
            arith_events.push(heap.new_str(op.event().as_bytes())?);
        }
        let memory_message = heap.new_str(b"not enough memory")?;
        let main_thread = heap.new_thread(0)?;
        let mode_key = heap.new_str(b"__mode")?;
        heap.mode_key = Some(mode_key);
        let gc_key = heap.new_str(b"__gc")?;
        heap.gc_key = Some(gc_key);
        heap.mem.reserved += (events.capacity() + arith_events.capacity()) * size_of::<StrRef>()
            + 8 * size_of::<Value>()
            + size_of::<crate::coro::Saved>()
            + size_of::<crate::coro::Info>();
        heap.mem.charge(4 * size_of::<RtError>())?;
        Ok(Vm {
            heap,
            stack: Vec::new(),
            frames: Vec::new(),
            top: 0,
            conts: Vec::new(),
            open_upvals: Vec::new(),
            tbc: Vec::new(),
            unwinding: Vec::with_capacity(4),
            current: 0,
            saved: vec![crate::coro::Saved::default()],
            info: vec![crate::coro::Info {
                status: crate::coro::Status::Running,
                object: Some(main_thread),
                error: None,
                closing: None,
                restore: 0,
                home: 0,
            }],
            free_ids: Vec::new(),
            resume_chain: Vec::new(),
            globals,
            string_meta: None,
            basic_metas: [None; 5],
            roots: Vec::new(),
            free_roots: Vec::new(),
            registry: Vec::with_capacity(8),
            registry_table: None,
            hook: Default::default(),
            events,
            arith_events,
            memory_message,
            steps: i64::MAX,
            step_limit: None,
            pending: None,
            host_floor: (0, 0),
            concat_pending: None,
            host_depth: 0,
            error_slot: Value::Nil,
            starting_handler: false,
            no_retry: false,
            guard: None,
            helpers: Vec::new(),
            random: [0; 4],
            raised_by: None,
            started: None,
            gc_generational: false,
            gc_stopped: false,
            closed: false,
            slack: 0,
            pause_thread: None,
            resuming_call: None,
            paused: false,
            slice: None,
            warn_on: false,
            warn_fn: None,
            request: None,
            then: Cont::Running,
            host: std::rc::Weak::new(),
            next_root: 0,
            ephemerons: Ephemerons::default(),
        })
    }

    // ---- small helpers ----

    /// The prototype a frame runs, if it is a Lua frame.
    fn proto_of(&self, f: &Frame) -> Option<&Rc<Proto>> {
        match f.kind {
            Kind::Lua { closure, .. } => Some(&self.heap.closure(closure).proto),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn event(&self, e: Event) -> StrRef {
        self.events[e as usize]
    }

    fn arith_event(&self, op: ArithOp) -> StrRef {
        let i = match op {
            ArithOp::Add => 0,
            ArithOp::Sub => 1,
            ArithOp::Mul => 2,
            ArithOp::Div => 3,
            ArithOp::IDiv => 4,
            ArithOp::Mod => 5,
            ArithOp::Pow => 6,
            ArithOp::BAnd => 7,
            ArithOp::BOr => 8,
            ArithOp::BXor => 9,
            ArithOp::Shl => 10,
            ArithOp::Shr => 11,
        };
        self.arith_events[i]
    }

    /// The memory error as a Lua value, which needs no allocation.
    pub(crate) fn memory_value(&self) -> Value {
        Value::Str(self.memory_message)
    }

    /// Charges moving `n` values, past the first few, as returning them
    /// is charged: varargs, a tail call's arguments, `{...}`.
    fn charge_values(&mut self, n: usize) -> Result<(), RtError> {
        if n > VALUES_PER_STEP {
            self.charge_steps(n / VALUES_PER_STEP)?;
        }
        Ok(())
    }

    /// The error at a stack limit: "stack overflow", or, for a message
    /// handler past its extra room too, "error in error handling" with no
    /// position, as C Lua's `LUA_ERRERR`.
    #[cold]
    fn overflow(&self) -> RtError {
        if self.in_handler() {
            RtError::msg("error in error handling".into())
        } else {
            self.rt_msg("stack overflow")
        }
    }

    /// Whether a message handler runs (or is starting), which may go past
    /// the limits by a little. Repeated failures at a limit must stay cheap.
    #[cold]
    fn in_handler(&self) -> bool {
        self.starting_handler || self.guards().flags & Guards::HANDLER != 0
    }

    /// At the frame limit: whether a message handler may still push one.
    #[cold]
    fn handler_room(&self) -> bool {
        self.frames.len() < MAX_FRAMES + HANDLER_FRAMES && self.in_handler()
    }

    /// Whether the stack may grow to `needed` slots (see `grow_stack`).
    pub(crate) fn stack_fits(&self, needed: usize) -> bool {
        needed <= MAX_STACK + EXTRA + MIN_NATIVE_STACK
    }

    /// Makes sure the stack has at least `needed` slots.
    #[inline]
    pub(crate) fn ensure_stack(&mut self, needed: usize) -> Result<(), RtError> {
        if needed <= self.stack.len() {
            return Ok(());
        }
        self.grow_stack(needed)
    }

    #[cold]
    #[inline(never)]
    fn grow_stack(&mut self, needed: usize) -> Result<(), RtError> {
        let max = MAX_STACK + EXTRA + MIN_NATIVE_STACK;
        if needed > max && (needed > max + HANDLER_SLOTS || !self.in_handler()) {
            return Err(self.overflow());
        }
        let new_len = needed.max(self.stack.len() * 2).max(64);
        let before = self.stack.capacity();
        if new_len > before {
            self.heap
                .mem
                .charge_thread((new_len - before) * size_of::<Value>())?;
            self.stack.reserve_exact(new_len - self.stack.len());
        }
        self.stack.resize(new_len, Value::Nil);
        Ok(())
    }

    /// A string value, counted against the memory limit.
    pub(crate) fn new_string(&mut self, bytes: &[u8]) -> Result<Value, RtError> {
        Ok(Value::Str(self.heap.new_str(bytes)?))
    }

    pub(crate) fn message_string(&mut self, text: &str) -> Result<Value, RtError> {
        if !text.chars().any(crate::text::is_byte) {
            return self.new_string(text.as_bytes());
        }
        let _room = self.heap.mem.temporary(text.len())?;
        self.new_string(&crate::text::to_bytes(text))
    }

    /// The name of a value's type for messages: `__name` if its metatable
    /// has one.
    /// As C Lua's `luaT_objtypename`: `__name` counts for a table (C Lua's
    /// userdata too), not for a value of another type with a metatable.
    pub(crate) fn type_name_of(&self, v: Value) -> crate::text::Lossy<'_> {
        if let Some(mt) = self.metatable(v).filter(|_| matches!(v, Value::Table(_))) {
            let name = self.heap.table(mt).get_str(
                self.event(Event::Name),
                &self.heap.strings,
                self.heap.seed,
            );
            if let Value::Str(s) = name {
                return crate::text::Lossy(self.heap.bytes(s));
            }
        }
        crate::text::Lossy(v.type_name().as_bytes())
    }

    /// The position "chunk:line:" of the running Lua function `level`
    /// levels down (1 = the innermost), if it is a Lua function.
    pub(crate) fn position(&self, level: usize) -> Option<String> {
        let frame = self.frames.iter().rev().nth(level.checked_sub(1)?)?;
        let proto = self.proto_of(frame)?;
        // Library code written in Lua has no position, as C functions.
        if &*proto.chunk.source == "[C]" {
            return None;
        }
        let line = proto.line_at(frame.pc.saturating_sub(1));
        Some(format!("{}:{}:", proto.chunk.source, line))
    }

    /// The position of the Lua code that called the running host function,
    /// as a library function's error gives it; `None` outside a host
    /// function, or when no Lua code called it.
    pub(crate) fn host_caller_position(&self) -> Option<String> {
        if self.host_floor.1 == 0 {
            return None;
        }
        self.position(1)
    }

    /// A stack traceback from `level` (1: the innermost frame), as C Lua
    /// writes it: past 22 levels, the first 10, a line saying how many are
    /// skipped (one fewer than are, as C Lua counts), and the last 11.
    /// The traceback of a thread's `frames`, with its continuations and
    /// stack: the running one's, or a coroutine's that waits.
    pub(crate) fn traceback_of(
        &self,
        frames: &[Frame],
        conts: &[Cont],
        stack: &[Value],
        level: usize,
        out: &mut crate::heap::Bytes,
    ) -> Result<(), RtError> {
        let mem = &self.heap.mem;
        const FIRST: usize = 10;
        const LAST: usize = 11;

        // The levels: frames that show a line, each with the continuation
        // of a native frame, counted on the way down so the walk stays
        // linear however many there are.
        let mut levels = [(0, None); FIRST + LAST + 1];
        let mut count = 0;
        let mut conts_seen = 0;
        for (i, frame) in frames.iter().rev().enumerate() {
            let cont = match frame.kind {
                Kind::Cont { .. } => {
                    conts_seen += 1;
                    conts
                        .len()
                        .checked_sub(conts_seen)
                        .and_then(|c| conts.get(c))
                }
                _ => None,
            };
            if i + 1 < level {
                continue;
            }
            let shows = match frame.kind {
                Kind::Lua { .. } => self.proto_of(frame).is_some(),
                // A message handler's frame shows the function that raised
                // the error, when one did.
                Kind::Cont { .. } => !matches!(
                    cont,
                    Some(Cont::Handler {
                        raised_by: None,
                        ..
                    })
                ),
                Kind::Boundary => true,
                Kind::CoBase => false,
            };
            if shows {
                if count >= levels.len() {
                    levels.copy_within(FIRST + 1.., FIRST);
                }
                levels[count.min(FIRST + LAST)] = (i, cont);
                count += 1;
            }
        }

        for (n, &(i, cont)) in levels.iter().take(count).enumerate() {
            if n == FIRST && count > levels.len() {
                out.write(
                    mem,
                    format_args!("\n\t...\t(skipping {} levels)", count - levels.len()),
                )?;
                continue;
            }
            let index = frames.len() - 1 - i;
            let frame = &frames[index];
            let by_caller = || self.named_by(index.checked_sub(1).and_then(|j| frames.get(j)));
            match frame.kind {
                Kind::Lua { tail, .. } => {
                    let Some(proto) = self.proto_of(frame) else {
                        continue;
                    };
                    let line = proto.line_at(frame.pc.saturating_sub(1));
                    out.write(
                        mem,
                        format_args!("\n\t{}:{}: in ", proto.chunk.source, line),
                    )?;
                    if proto.line_defined == 0 {
                        out.write(mem, format_args!("main chunk"))?;
                    } else if let Ret::Hook { .. } = frame.ret {
                        out.write(mem, format_args!("hook '?'"))?;
                    } else if !tail && let Some(name) = by_caller() {
                        out.write(mem, format_args!("{name}"))?;
                    } else {
                        out.write(
                            mem,
                            format_args!(
                                "function <{}:{}>",
                                proto.chunk.source, proto.line_defined
                            ),
                        )?;
                    }
                    if tail {
                        out.write(mem, format_args!("\n\t(...tail calls...)"))?;
                    }
                }
                Kind::Cont { .. } => {
                    let native = match (cont, stack.get(frame.func)) {
                        (
                            Some(Cont::Handler {
                                raised_by: Some(n), ..
                            }),
                            _,
                        )
                        | (_, Some(Value::Native(n))) => Some(*n),
                        _ => None,
                    };
                    // Where it is found among the loaded modules, as C Lua
                    // names a C function; else as its caller named it.
                    self.trace_native(
                        out,
                        native,
                        index.checked_sub(1).and_then(|j| frames.get(j)),
                    )?;
                }
                Kind::Boundary => out.write(mem, format_args!("\n\t[C]: in ?"))?,
                Kind::CoBase => {}
            }
        }
        Ok(())
    }

    pub(crate) fn trace_native(
        &self,
        out: &mut crate::heap::Bytes,
        native: Option<NativeRef>,
        caller: Option<&Frame>,
    ) -> Result<(), RtError> {
        let mem = &self.heap.mem;
        if let Some(name) = native.and_then(|n| self.global_name(n)) {
            out.write(mem, format_args!("\n\t[C]: in function '{name}'"))?;
        } else if let Some(name) = self.named_by(caller) {
            out.write(mem, format_args!("\n\t[C]: in {name}"))?;
        } else {
            out.write(mem, format_args!("\n\t[C]: in ?"))?;
        }
        Ok(())
    }

    /// What the call instruction of `caller` named the function it called,
    /// as a traceback gives it: a metamethod after its event when the
    /// instruction is no call.
    fn named_by<'a>(
        &'a self,
        caller: Option<&Frame>,
    ) -> Option<impl std::fmt::Display + 'a + use<'a>> {
        let f = caller?;
        let p = self.proto_of(f)?;
        let pc = f.pc.checked_sub(1)?;
        let (kind, name) = if let Some(event) = meta_event(p.code.get(pc)?) {
            ("metamethod", event.as_bytes())
        } else {
            let (kind, name) = p.name_of(pc, 0)?;
            (
                match kind {
                    NameKind::Global => "function",
                    NameKind::Constant => return None,
                    kind => kind.text(),
                },
                name,
            )
        };
        Some(std::fmt::from_fn(move |out| {
            write!(out, "{kind} '{}'", crate::text::quoted_name(name))
        }))
    }

    /// Runs `f` to the end now, as library setup does; host functions may
    /// not be called.
    pub(crate) fn run_now(&mut self, f: Value, args: &[Value]) -> Result<Vec<Value>, RtError> {
        let at = self.prepare_call(args.len())?;
        self.stack[at + 2..at + 2 + args.len()].copy_from_slice(args);
        let func = self.start_call(at, f, args.len())?;
        match self.run() {
            Ok(Exit::Done) => {}
            Ok(Exit::HostCall) => {
                self.pending = None;
                self.end_call();
                return Err(RtError::msg(
                    "a host function was called during library setup".into(),
                ));
            }
            Err(e) => {
                self.end_call();
                return Err(e);
            }
        }
        let out = self.stack[func..self.top.max(func)].to_vec();
        self.end_call();
        Ok(out)
    }

    /// A runtime error with the position of the running Lua function: the
    /// one whose instruction failed, or which called the library function
    /// that failed. A library function called by another one (`pcall`)
    /// gives no position, as in C Lua.
    pub(crate) fn rt_msg(&self, msg: impl std::fmt::Display) -> RtError {
        self.error_from(true, msg)
    }

    fn error_from(&self, in_lua: bool, msg: impl std::fmt::Display) -> RtError {
        let at = if in_lua {
            self.caller()
                .and_then(|fi| self.position(self.frames.len() - fi))
        } else {
            None
        };
        let bytes = match at {
            Some(at) => crate::heap::Bytes::formatted(&self.heap.mem, format_args!("{at} {msg}")),
            None => crate::heap::Bytes::formatted(&self.heap.mem, format_args!("{msg}")),
        };
        match bytes {
            Ok(bytes) => {
                #[cfg(feature = "coverage")]
                crate::cov::hit_message(&String::from_utf8_lossy(&bytes));
                RtError(Box::new(Raised::Formatted(Box::new(bytes))))
            }
            Err(_) => RtError::memory(),
        }
    }

    /// The frame that runs, or that called the library function that does:
    /// the top one. A library function that goes on after a call it asked
    /// for has its own there (`Cont::Running`): its caller is below.
    fn caller(&self) -> Option<usize> {
        let top = self.frames.len().checked_sub(1)?;
        let resumed = matches!(self.frames[top].kind, Kind::Cont { .. })
            && matches!(self.conts.last(), Some(Cont::Running));
        top.checked_sub(usize::from(resumed))
    }

    /// The name the calling Lua code gave the function it is calling now,
    /// if `caller` is Lua code at a call.
    pub(crate) fn call_site_name(&self) -> Option<(NameKind, &[u8])> {
        self.call_site_name_at(self.caller()?)
    }

    /// The name the Lua code of frame `fi` gave the function it is
    /// calling, if that frame is Lua code at a call.
    pub(crate) fn call_site_name_at(&self, fi: usize) -> Option<(NameKind, &[u8])> {
        let frame = self.frames.get(fi)?;
        let proto = self.proto_of(frame)?;
        let pc = frame.pc.checked_sub(1)?;
        match proto.code.get(pc)? {
            Op::Call { .. } | Op::TailCall { .. } | Op::TForCall { .. } => proto.name_of(pc, 0),
            _ => None,
        }
    }

    /// For the libraries' own Lua code (chunk `=[C]`), which stands in for
    /// C Lua's C functions: the frame of the library function that runs
    /// it (waiting, a continuation), and the frame that called that
    /// function, which C Lua's messages refer to (`luaL_where(L, 1)`).
    pub(crate) fn lib_frames(&self) -> Option<(usize, usize)> {
        let mut i = self.frames.len();
        loop {
            i = i.checked_sub(1)?;
            let frame = &self.frames[i];
            match frame.kind {
                Kind::Lua { .. }
                    if self
                        .proto_of(frame)
                        .is_some_and(|p| &*p.chunk.chunkname == "=[C]") => {}
                Kind::Cont { .. } => return Some((i, i.checked_sub(1)?)),
                _ => return None,
            }
        }
    }

    /// "chunk:line: " of frame `fi` if it is Lua code, as C Lua's
    /// `luaL_where` gives it; empty otherwise.
    pub(crate) fn position_of_frame(&self, fi: usize) -> String {
        match self.frames.get(fi) {
            Some(frame) => match self.proto_of(frame) {
                Some(proto) if &*proto.chunk.chunkname != "=[C]" => {
                    let line = proto.line_at(frame.pc.saturating_sub(1));
                    format!("{}:{}: ", proto.chunk.source, line)
                }
                _ => String::new(),
            },
            None => String::new(),
        }
    }

    /// The name the source gives operand `slot` of the running instruction.
    fn varinfo(&self, slot: u8) -> impl std::fmt::Display + '_ {
        std::fmt::from_fn(move |out| {
            if let Some(frame) = self.frames.last()
                && let Some((kind, name)) = self
                    .proto_of(frame)
                    .and_then(|p| p.name_of(frame.pc.saturating_sub(1), slot))
            {
                write!(
                    out,
                    " ({} '{}')",
                    kind.text(),
                    crate::text::quoted_name(name)
                )?;
            }
            Ok(())
        })
    }

    pub(crate) fn tostring_basic(&self, v: Value) -> Option<Vec<u8>> {
        match v {
            Value::Int(i) => Some(i.to_string().into_bytes()),
            Value::Float(f) => Some(float_to_string(f).into_bytes()),
            _ => None,
        }
    }

    // ---- metatables ----

    #[inline]
    pub(crate) fn metatable(&self, v: Value) -> Option<TableRef> {
        match v {
            Value::Table(t) => self.heap.table(t).meta,
            Value::Str(_) => self.string_meta,
            Value::Nil => self.basic_metas[0],
            Value::Bool(_) => self.basic_metas[1],
            Value::Int(_) | Value::Float(_) => self.basic_metas[2],
            Value::Closure(_) | Value::Native(_) => self.basic_metas[3],
            Value::Thread(_) => self.basic_metas[4],
        }
    }

    pub(crate) fn keep_values(&mut self, add: impl FnOnce(&mut Vec<Value>)) -> usize {
        let roots = self.registry.len();
        let before = self.registry.capacity();
        add(&mut self.registry);
        self.heap.mem.reserved += (self.registry.capacity() - before) * size_of::<Value>();
        roots
    }

    /// Sets the metatable of `v`: a table's own, or its type's, as C Lua's
    /// `lua_setmetatable` (no `__metatable` check: callers do that). A
    /// table with `__gc` in it is registered for finalization.
    #[inline(always)]
    pub(crate) fn set_metatable(&mut self, v: Value, mt: Option<TableRef>) -> Result<(), RtError> {
        let slot = match v {
            Value::Table(t) => {
                let (weak, fin) = if let Some(m) = mt {
                    let meta = self.heap.table(m);
                    let seed = self.heap.seed;
                    (
                        self.heap
                            .mode_key
                            .is_some_and(|k| matches!(meta.get_short(k, seed), Value::Str(_))),
                        !self.closed
                            && self
                                .heap
                                .gc_key
                                .is_some_and(|k| !meta.get_short(k, seed).is_nil()),
                    )
                } else {
                    (false, false)
                };
                if fin || weak != (self.heap.table(t).moves & crate::table::Table::WEAK != 0) {
                    let prepare = |vm: &mut Vm| Ok(vm.heap.register(t, weak, fin)?);
                    if let Err(e) = prepare(self) {
                        let roots = self.keep_values(|out| {
                            out.push(v);
                            out.extend(mt.map(Value::Table));
                        });
                        let result = self.second_try(e, None, prepare);
                        self.registry.truncate(roots);
                        result?;
                    }
                }
                if let Some(m) = mt {
                    self.heap.barrier_table(t, Value::Nil, Value::Table(m));
                }
                self.heap.table_mut(t).meta = mt;
                return Ok(());
            }
            Value::Str(_) => &mut self.string_meta,
            Value::Nil => &mut self.basic_metas[0],
            Value::Bool(_) => &mut self.basic_metas[1],
            Value::Int(_) | Value::Float(_) => &mut self.basic_metas[2],
            Value::Closure(_) | Value::Native(_) => &mut self.basic_metas[3],
            Value::Thread(_) => &mut self.basic_metas[4],
        };
        *slot = mt;
        Ok(())
    }

    /// The metamethod `name` of `v`, or nil.
    #[inline]
    pub(crate) fn metamethod(&self, v: Value, name: StrRef) -> Value {
        match self.metatable(v) {
            Some(mt) => self
                .heap
                .table(mt)
                .get_str(name, &self.heap.strings, self.heap.seed),
            None => Value::Nil,
        }
    }

    // ---- raw table access ----

    #[inline]
    pub(crate) fn raw_get(&self, t: TableRef, key: Value) -> Value {
        self.heap
            .table(t)
            .get(key, &self.heap.strings, self.heap.seed)
    }

    pub(crate) fn raw_set(&mut self, t: TableRef, key: Value, val: Value) -> Result<(), RtError> {
        let crate::heap::Heap {
            tables,
            strings,
            mem,
            seed,
            ..
        } = &mut self.heap;
        match tables
            .get_mut(t.idx, t.generation)
            .set(key, val, strings, *seed, mem)
        {
            Ok(()) => {
                self.heap.barrier_table(t, key, val);
                Ok(())
            }
            Err(KeyError::Nil) => Err(self.rt_msg("table index is nil")),
            Err(KeyError::NaN) => Err(self.rt_msg("table index is NaN")),
            Err(KeyError::Memory) => Err(RtError::memory()),
        }
    }

    pub(crate) fn raw_len(&self, t: TableRef) -> i64 {
        self.heap.table(t).len(&self.heap.strings, self.heap.seed)
    }

    // ---- upvalues ----

    fn find_upval(&mut self, slot: usize) -> Result<UpvalRef, RtError> {
        match self.open_upvals.binary_search_by_key(&slot, |(s, _)| *s) {
            Ok(i) => Ok(self.open_upvals[i].1),
            Err(i) => {
                if self.open_upvals.len() == self.open_upvals.capacity() {
                    let more = self
                        .heap
                        .mem
                        .grow_thread(self.open_upvals.len(), size_of::<(usize, UpvalRef)>())?;
                    self.open_upvals.reserve_exact(more);
                }
                let u = self.heap.new_upval(Upval::Open {
                    thread: self.current,
                    slot: slot as u32,
                })?;
                self.open_upvals.insert(i, (slot, u));
                Ok(u)
            }
        }
    }

    /// Closes the open upvalues from `level` up.
    #[inline]
    fn close_upvals(&mut self, level: usize) {
        if self
            .open_upvals
            .last()
            .is_some_and(|&(slot, _)| slot >= level)
        {
            self.close_upvals_from(level);
        }
    }

    #[inline(never)]
    fn close_upvals_from(&mut self, level: usize) {
        while let Some(&(slot, u)) = self.open_upvals.last() {
            if slot < level {
                break;
            }
            let v = self.stack[slot];
            *self.heap.upval_mut(u) = Upval::Closed(v);
            self.heap.barrier_upval(u, v);
            self.open_upvals.pop();
        }
    }

    // ---- the collector ----

    /// Collects a step if the heap has grown past its threshold.
    #[inline]
    pub(crate) fn check_gc(&mut self) {
        if self.heap.mem.used > self.heap.mem.trigger.get() {
            self.gc_step(None);
        }
    }

    /// As `check_gc`, at an instruction of the topmost Lua function that
    /// uses no register from `end` on (it makes a value there, or calls
    /// with its arguments below): those hold only garbage, as C Lua's
    /// `checkGC(L, ra + 1)` takes them.
    #[inline]
    fn check_gc_at(&mut self, end: usize) {
        if self.heap.mem.used > self.heap.mem.trigger.get() {
            self.gc_step(Some(end));
        }
    }

    /// One step of the incremental collector, paid for by what was
    /// allocated since the last one.
    #[cold]
    #[inline(never)]
    fn gc_step(&mut self, end: Option<usize>) {
        if self.gc_stopped {
            self.heap.mem.set_threshold(usize::MAX);
            return;
        }
        let mem = &mut self.heap.mem;
        let live = mem.live();
        if live <= mem.threshold {
            mem.set_threshold(mem.threshold);
            return;
        }
        let debt = (live - mem.threshold).saturating_add(STEP_BYTES);
        let units = step_units(debt, self.heap.stepmul);
        // The collector's work counts against the step limit too, or a
        // script could make each of its steps cost thousands of units
        // (`setstepmul` and `restart` in a loop). Callers are slow paths,
        // where `steps` is current; the next charge point sees the result.
        self.steps = self
            .steps
            .saturating_sub((units / GC_UNITS_PER_STEP) as i64);
        self.gc_work(units, end);
    }

    /// Charges `units` of collection work as the automatic steps are
    /// charged: for `collectgarbage("step")`, whose work grows with
    /// `setstepmul` and with the slots a sweep visits.
    pub(crate) fn charge_gc_work(&mut self, units: usize) -> Result<(), RtError> {
        self.charge_steps(units / GC_UNITS_PER_STEP)
    }

    /// What allocating `bytes` pays for; a basic step for 0.
    pub(crate) fn step_units_for(&self, bytes: usize) -> usize {
        let bytes = if bytes == 0 { STEP_BYTES } else { bytes };
        step_units(bytes, self.heap.stepmul)
    }

    /// Does about `units` of collection work, starting a cycle if none is
    /// running; true when a cycle ended, and the units done (fewer when a
    /// cycle ends first). `call_end` is as for `collect_from`.
    pub(crate) fn gc_work(&mut self, units: usize, call_end: Option<usize>) -> (bool, usize) {
        let mut left = units;
        let ended = loop {
            match self.heap.gc.phase {
                Phase::Pause => self.start_cycle(),
                Phase::Mark => {
                    let before = left;
                    let done =
                        self.heap
                            .propagate_some(&mut self.ephemerons, &self.info, &mut left);
                    self.heap.mark_work = self.heap.mark_work.saturating_add(before - left);
                    if !done {
                        break false;
                    }
                    // Refill an empty gray stack from a bounded slice.
                    // Slots can change before atomic revisits them.
                    if self.next_root < self.roots.len() {
                        if left == 0 {
                            break false;
                        }
                        let end = (self.next_root + left.min(32)).min(self.roots.len());
                        for &v in self.roots[self.next_root..end].iter().flatten() {
                            self.heap.mark(v);
                        }
                        left -= end - self.next_root;
                        self.next_root = end;
                        continue;
                    }
                    if left == 0 {
                        break false;
                    }
                    let scan = self.heap.mark_ephemerons(&mut self.ephemerons, Some(left));
                    if scan != 0 {
                        self.heap.mark_work = self.heap.mark_work.saturating_add(scan);
                        // Only the last part can exceed the slice. Charge
                        // its excess here, the rest through the usual budget.
                        let extra = scan.saturating_sub(left);
                        self.steps = self
                            .steps
                            .saturating_sub((extra / GC_UNITS_PER_STEP) as i64);
                        left = left.saturating_sub(scan);
                        if left == 0 {
                            break false;
                        }
                        continue;
                    }
                    self.atomic(call_end);
                }
                Phase::Sweep => break self.sweep(&mut left).0,
            }
        };
        if self.heap.gc.phase != Phase::Pause {
            self.heap
                .mem
                .set_threshold(self.heap.mem.live().saturating_add(STEP_BYTES));
        }
        if self.gc_stopped {
            self.heap.mem.set_threshold(usize::MAX);
        }
        (ended, units.saturating_sub(left))
    }

    /// The first stack slot no frame uses.
    pub(crate) fn live_top(&self, call_end: Option<usize>) -> usize {
        let mut top = if self.host_floor.0 == self.current {
            self.host_floor.1 as usize
        } else {
            0
        };
        // A host call keeps its arguments just as a built-in does.
        // A nested Lua call starts above them (last.base > end).
        let call_end = call_end.or_else(|| (top != 0).then_some(top));
        if let Some(p) = &self.pending {
            top = top.max(p.func + p.nargs + 1);
        }
        let len = self.stack.len();
        match (call_end, self.frames.last()) {
            // A library function called from the topmost Lua function: the
            // call sits above all of that function's live registers, so the
            // registers past its arguments hold only garbage, and the frames
            // below end where that function begins.
            (Some(end), Some(last))
                if matches!(last.kind, Kind::Lua { .. }) && last.base <= end =>
            {
                top.max(end).min(len)
            }
            _ => {
                let top = top.max(self.top).max(call_end.unwrap_or(0));
                self.extent(&self.frames, top, len)
            }
        }
    }

    /// The first stack slot that frames `frames` (and a `top`) do not use,
    /// for a stack of `len` slots.
    pub(crate) fn extent(&self, frames: &[Frame], top: usize, len: usize) -> usize {
        // Each frame below the last ends at the next frame's base.
        let Some(f) = frames.last() else {
            return top.min(len);
        };
        let own = match &f.kind {
            Kind::Lua {
                closure, nvarargs, ..
            } => {
                // Before its first instruction a vararg function's
                // arguments may go past its registers.
                let args = if f.pc == 0 { *nvarargs as usize } else { 0 };
                let registers = self.heap.closure(*closure).proto.max_stack as usize;
                f.base + args.max(registers + EXTRA)
            }
            // A continuation keeps values below its call. Arguments
            // and results above it are covered by top. Its spare native
            // slots can still contain objects awaiting finalization.
            Kind::Cont { at } => (*at as usize).max(f.base),
            Kind::Boundary => f.base + MIN_NATIVE_STACK,
            Kind::CoBase => 2,
        };
        top.max(own).min(len)
    }

    /// A full collection.
    pub(crate) fn collect(&mut self) {
        self.collect_from(None);
    }

    /// A full collection asked for by a library function whose arguments
    /// end at `call_end`. A cycle in progress is given up: this one starts
    /// again from the roots.
    pub(crate) fn collect_from(&mut self, call_end: Option<usize>) -> bool {
        self.start_cycle();
        self.finish_collection(call_end)
    }

    fn finish_collection(&mut self, call_end: Option<usize>) -> bool {
        self.atomic(call_end);
        let mut all = usize::MAX;
        self.sweep(&mut all).1
    }

    /// Whether the cycle ended and whether dead callbacks released roots.
    fn sweep(&mut self, budget: &mut usize) -> (bool, bool) {
        let done = self.heap.sweep_some(budget);
        self.free_collected_threads();
        let released = self.release_dropped();
        if done {
            self.heap.finish_cycle();
        }
        (done, released)
    }

    /// Start with fixed roots. Mark host handles incrementally and
    /// revisit them with the stacks at atomic.
    fn start_cycle(&mut self) {
        self.release_dropped();
        crate::cov::hit_str("gc: cycle");
        // A full or emergency collection can interrupt incremental marking.
        if self.heap.weak_found() != 0 {
            self.ephemerons.release(&mut self.heap.mem);
        }
        self.heap.start_collection();
        self.next_root = 0;
        self.mark_fixed_roots();
    }

    fn mark_fixed_roots(&mut self) {
        self.heap.mark_table(self.globals);
        if let Some(m) = self.string_meta {
            self.heap.mark_table(m);
        }
        for m in self.basic_metas.into_iter().flatten() {
            self.heap.mark_table(m);
        }
        if let Some(r) = self.registry_table {
            self.heap.mark_table(r);
        }
        for i in 0..self.registry.len() {
            let v = self.registry[i];
            self.heap.mark(v);
        }
        for i in 0..self.events.len() {
            self.heap.mark(Value::Str(self.events[i]));
        }
        for i in 0..self.arith_events.len() {
            self.heap.mark(Value::Str(self.arith_events[i]));
        }
        self.heap.mark(Value::Str(self.memory_message));
        if let Some(k) = self.heap.mode_key {
            self.heap.mark(Value::Str(k));
        }
        if let Some(k) = self.heap.gc_key {
            self.heap.mark(Value::Str(k));
        }
        let work = self.heap.mark_finalizing(&mut self.ephemerons, &self.info);
        self.steps = self.steps.saturating_sub((work / GC_UNITS_PER_STEP) as i64);
    }

    /// The end of marking, in one go: the stacks, the roots again (they
    /// change without barriers), what is still gray, the threads reached,
    /// then the weak tables are cleared and the sweep can begin.
    fn atomic(&mut self, call_end: Option<usize>) {
        crate::cov::hit_str("gc: atomic");
        let top = self.live_top(call_end);
        // Done in one go, so not paid for by the step's units: counted
        // here and charged as the automatic steps are.
        let mut work = top;
        // Slots above what is in use may hold garbage: clear them.
        for v in &mut self.stack[top..] {
            *v = Value::Nil;
        }
        for i in 0..top {
            let v = self.stack[i];
            self.heap.mark(v);
            work += self.heap.trace_batch(&mut self.ephemerons, &self.info);
        }
        self.mark_fixed_roots();
        for &v in self.roots.iter().flatten() {
            self.heap.mark(v);
            work += self.heap.trace_batch(&mut self.ephemerons, &self.info);
        }
        self.heap.mark(self.error_slot);
        // A dying coroutine may need to grow its traceback before it
        // switches back. Its error is not on either stack yet.
        if let Some(error) = self.info[self.current as usize].error {
            self.heap.mark(error);
        }
        for i in 0..self.open_upvals.len() {
            let u = self.open_upvals[i].1;
            self.heap.mark_upval(u);
        }
        let mut held = Vec::new();
        for f in &self.frames {
            match &f.kind {
                Kind::Lua { closure, .. } => self.heap.mark(Value::Closure(*closure)),
                Kind::Cont { .. } | Kind::Boundary | Kind::CoBase => {}
            }
        }
        for c in &self.conts {
            c.values(&mut held);
            for v in held.drain(..) {
                self.heap.mark(v);
            }
            work += self.heap.trace_batch(&mut self.ephemerons, &self.info);
        }
        for e in &self.unwinding {
            e.values(&mut held);
        }
        for v in held {
            self.heap.mark(v);
        }
        // The threads waiting for the ones they resumed, and the main
        // thread while a coroutine runs, are roots too; any other thread
        // is traced when something reaches its object.
        let mut values = Vec::new();
        for i in 0..=self.resume_chain.len() {
            let id = self.resume_chain.get(i).copied().unwrap_or(0);
            if id != self.current {
                work = work.saturating_add(self.mark_thread(id, &mut values));
                work += self.heap.trace_batch(&mut self.ephemerons, &self.info);
            }
        }
        if let Some(o) = self.info.get(self.current as usize).and_then(|i| i.object) {
            self.heap.mark(Value::Thread(o));
            work += 1;
        }
        work = work.saturating_add(self.mark_to_fixpoint(values));
        // Weak values go before finalizers can see them; weak keys only
        // after, so a finalizer still finds what its object keys.
        let found_before = self.heap.weak_found();
        work = work.saturating_add(self.heap.clear_weak(0, false));
        if self.heap.separate_unreached() {
            self.heap.mark_work = self.heap.mark_work.saturating_add(work);
            let pending = self.heap.mark_finalizing(&mut self.ephemerons, &self.info);
            self.heap.revival_work = pending.saturating_add(self.mark_to_fixpoint(Vec::new()));
            work = work.saturating_add(self.heap.revival_work);
        }
        work = work.saturating_add(self.heap.clear_weak(0, true));
        work = work.saturating_add(self.heap.clear_weak(found_before, false));
        self.steps = self.steps.saturating_sub((work / GC_UNITS_PER_STEP) as i64);
        self.heap.gc.phase = Phase::Sweep;
        self.shrink(top);
        self.shrink_waiting();
    }

    fn mark_thread(&mut self, id: u32, held: &mut Vec<Value>) -> usize {
        let Some(info) = self.info.get(id as usize) else {
            return 0;
        };
        let s = &self.saved[info.home as usize];
        let extent = self.extent(&s.frames, s.top, s.stack.len());
        let mut work = extent + s.open_upvals.len();
        held.extend(info.error);
        held.extend(info.object.map(Value::Thread));
        for &v in &s.stack[..extent] {
            self.heap.mark(v);
            work += self.heap.trace_batch(&mut self.ephemerons, &self.info);
        }
        for f in &s.frames {
            if let Kind::Lua { closure, .. } = f.kind {
                self.heap.mark(Value::Closure(closure));
                work += 1;
            }
        }
        for &(_, u) in &s.open_upvals {
            self.heap.mark_upval(u);
        }
        for c in &s.conts {
            c.values(held);
        }
        for e in &s.unwinding {
            e.values(held);
        }
        work += held.len();
        for v in held.drain(..) {
            self.heap.mark(v);
        }
        work
    }

    /// Traces the stacks reached until nothing is gray.
    fn mark_to_fixpoint(&mut self, mut values: Vec<Value>) -> usize {
        let mut work = 0usize;
        loop {
            work = work.saturating_add(self.heap.propagate(&mut self.ephemerons, &self.info));
            if self.heap.thread_queue.is_empty() {
                break;
            }
            while let Some(idx) = self.heap.thread_queue.pop() {
                if let Some(id) = self.heap.thread_id_at(idx)
                    && id != self.current
                {
                    work = work.saturating_add(self.mark_thread(id, &mut values));
                }
            }
        }
        work
    }

    /// Gives back stack and frame space a deep call left behind, keeping
    /// room so they do not shrink and grow back and forth.
    fn shrink(&mut self, live: usize) {
        let keep = (live + live.max(256) + MIN_NATIVE_STACK).max(close_top(&self.tbc));
        if self.stack.len() > keep * 2 {
            let before = self.stack.capacity();
            self.stack.truncate(keep);
            self.stack.shrink_to(keep);
            let after = self.stack.capacity();
            self.heap
                .mem
                .release_thread((before - after) * size_of::<Value>());
        }
        macro_rules! trim {
            ($v:ident, $size:ty, $slack:expr) => {{
                let v = &mut self.$v;
                let before = v.capacity();
                let keep = (v.len() + $slack) * 2;
                if before > keep * 2 {
                    v.shrink_to(keep);
                    self.heap
                        .mem
                        .release_thread((before - v.capacity()) * size_of::<$size>());
                }
            }};
        }
        trim!(frames, Frame, 64);
        trim!(conts, Cont, 64);
        trim!(tbc, usize, 16);
        trim!(open_upvals, (usize, UpvalRef), 16);
        trim!(resume_chain, u32, 4);
    }

    // ---- calls ----

    /// Calls the value at `func` with the `nargs` values after it.
    /// Keep the host check out of the loop's library call. The other
    /// calls need more registers saved than a host request does.
    #[inline(never)]
    pub(crate) fn call_value(
        &mut self,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<Called, RtError> {
        if let Some(&Value::Native(n)) = self.stack.get(func)
            && n.generation & NativeRef::HOST != 0
            && self.hook.mask & crate::hook::MASK_CALL == 0
        {
            self.request_host(n, func, nargs, nres, ret);
            return Ok(Called::Host);
        }
        self.call_other(func, nargs, nres, ret)
    }

    fn request_host(&mut self, native: NativeRef, func: usize, nargs: usize, nres: i32, ret: Ret) {
        self.pending = Some(Pending {
            native,
            func,
            nargs,
            nres,
            ret,
        });
    }

    /// Calls with a hook, Lua functions, built-ins and `__call`.
    #[inline(never)]
    fn call_other(
        &mut self,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<Called, RtError> {
        if let Value::Closure(c) = self.stack[func] {
            return self.push_lua(c, func, nargs, nres, ret, false);
        }
        if let Value::Native(n) = self.stack[func] {
            return match self.heap.native(n).kind {
                NativeKind::Builtin(f) => self.call_builtin(f, n, func, nargs, nres, ret, false),
                NativeKind::Host(_) => {
                    if self.hook.mask & crate::hook::MASK_CALL != 0
                        && let Some(c) = self.hook_native_call(func, nargs, nres, ret)?
                    {
                        return Ok(c);
                    }
                    self.request_host(n, func, nargs, nres, ret);
                    Ok(Called::Host)
                }
            };
        }
        let nargs = self.resolve_call(func, nargs)?;
        self.call_or_collect(func + nargs + 1, move |vm| {
            vm.call_value(func, nargs, nres, ret)
        })
    }

    fn resolve_call(&mut self, func: usize, nargs: usize) -> Result<usize, RtError> {
        // `__call` may make a value callable; follow it a few times. Each
        // time the arguments move, so the instruction cannot run again:
        // what may run out of memory collects for itself.
        for nargs in (nargs..).take(MAX_META_CHAIN) {
            let v = self.stack[func];
            let end = func + 1 + nargs;
            if v.is_function() {
                return Ok(nargs);
            }
            let h = self.metamethod(v, self.event(Event::Call));
            if h.is_nil() {
                return Err(self.call_error(v));
            }
            // Insert the handler before the arguments: a step, and the
            // arguments moved up.
            self.charge_steps(1 + nargs / VALUES_PER_STEP)?;
            self.or_collect(Some(end), move |vm| vm.ensure_stack(end + 1))?;
            self.stack.copy_within(func..end, func + 1);
            self.stack[func] = h;
        }
        Err(self.rt_msg("'__call' chain too long; possible loop"))
    }

    fn call_error(&self, v: Value) -> RtError {
        let info = self.varinfo(0);
        self.rt_msg(format_args!(
            "attempt to call a {} value{}",
            self.type_name_of(v),
            info
        ))
    }

    /// Pushes a frame for Lua function `c`, called at `func` (`tail`: in
    /// its caller's place). `Called::Lua`, or what a call hook made.
    #[inline(always)]
    fn push_lua(
        &mut self,
        c: ClosureRef,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
        tail: bool,
    ) -> Result<Called, RtError> {
        // A call costs a step, as in the hot loop.
        self.charge_steps(1)?;
        let proto = &self.heap.closure(c).proto;
        let (nparams, max_stack, vararg) = (
            proto.nparams as usize,
            proto.max_stack as usize,
            proto.vararg,
        );
        if self.frames.len() >= MAX_FRAMES && !self.handler_room() {
            return Err(self.overflow());
        }
        // A vararg function's first instruction, `VarargPrep`, moves its
        // fixed parameters above the varargs: here the frame keeps the
        // count of the arguments for it.
        let base = func + 1;
        self.ensure_stack(base + WINDOW.max(max_stack + EXTRA))?;
        // Missing arguments are nil; other registers are always written
        // before they are read.
        for v in &mut self.stack[base + nargs..base + nparams.max(nargs)] {
            *v = Value::Nil;
        }
        let nvarargs = nargs as u32;
        let guards = self.guards();
        self.heap.mem.push_frame(
            &mut self.frames,
            Frame {
                func,
                base,
                pc: 0,
                nres,
                guards,
                ret,
                kind: Kind::Lua {
                    closure: c,
                    nvarargs,
                    tail,
                },
            },
        )?;
        // A vararg function's call hook comes after its `VarargPrep`, as
        // in C Lua.
        if self.hook.mask != 0 && !vararg {
            return self.hook_entry(tail, 0);
        }
        Ok(Called::Lua)
    }

    /// `direct`: called by a call instruction of the topmost Lua function,
    /// whose registers past the arguments hold only garbage.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn call_builtin(
        &mut self,
        f: Builtin,
        native: NativeRef,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
        direct: bool,
    ) -> Result<Called, RtError> {
        if self.hook.mask & crate::hook::MASK_CALL != 0
            && let Some(c) = self.hook_native_call(func, nargs, nres, ret)?
        {
            return Ok(c);
        }
        self.call_builtin_now(f, native, func, nargs, nres, ret, direct)
    }

    /// Calls a library function, its call hook done.
    #[allow(clippy::too_many_arguments)]
    fn call_builtin_now(
        &mut self,
        f: Builtin,
        native: NativeRef,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
        direct: bool,
    ) -> Result<Called, RtError> {
        self.builtin_body(f, native, func, nargs, nres, ret, direct)
    }

    /// `call_builtin_now`, inline where the call is the commonest (from a
    /// call instruction, results as values), so what it does with them is
    /// known there; what a library function does besides returning, out
    /// of line.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn builtin_body(
        &mut self,
        f: Builtin,
        native: NativeRef,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
        direct: bool,
    ) -> Result<Called, RtError> {
        // Only with the feature: the name costs a look-up.
        #[cfg(feature = "coverage")]
        crate::cov::hit_str(&self.heap.native(native).name);
        self.ensure_stack(func + 1 + nargs + MIN_NATIVE_STACK)?;
        // The arguments must survive a collection at this safe point.
        self.top = self.top.max(func + 1 + nargs);
        if direct {
            self.check_gc_at(func + 1 + nargs);
        } else {
            self.check_gc();
        }
        let args = Args {
            base: func + 1,
            n: nargs,
            func: native,
        };
        let flow = match f(self, args) {
            Ok(flow) => flow,
            Err(e) => {
                // An xpcall handler's traceback names it, as C Lua's frame.
                self.raised_by = Some(native);
                return Err(e);
            }
        };
        let n = match flow {
            Flow::Return(n) => n,
            Flow::Call(at) => return self.first_call(at, func, nres, ret),
            Flow::Request => return self.builtin_flow(func, nres, ret),
        };
        // The frame driving finalizers has no corresponding call event.
        if self.hook.mask != 0 && !matches!(ret, Ret::Finalizer { .. }) {
            return self.native_return_hooked(func, func + 1, n, nres, ret);
        }
        self.finish_call(func, func + 1, n, nres, ret);
        Ok(Called::Done)
    }

    /// Asks, from a library function, for a call of the function at `at`
    /// with the `nargs` values after it; then it goes on with `then`.
    #[inline]
    pub(crate) fn call_then(&mut self, at: usize, nargs: usize, then: Cont) -> Flow {
        self.then = then;
        self.top = at + 1 + nargs;
        Flow::Call(at)
    }

    /// Asks, from a library function, for `r` instead of returning.
    #[inline]
    pub(crate) fn ask(&mut self, r: Request) -> Flow {
        self.request = Some(r);
        Flow::Request
    }

    /// The first call a library function asks for: from now on it has a
    /// frame, which stays for those it asks for next (`resume_cont`).
    #[inline(never)]
    fn first_call(
        &mut self,
        at: usize,
        func: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<Called, RtError> {
        let then = std::mem::replace(&mut self.then, Cont::Running);
        self.push_cont(func, nres, ret, then, at)?;
        self.call_requested(at)
    }

    /// A continuation or fresh coroutine wants all results of this call.
    /// A Lua function only pushes a frame. Anything else can ask for
    /// another call immediately, so leave it to the frame loop.
    #[inline]
    pub(crate) fn call_requested(&mut self, at: usize) -> Result<Called, RtError> {
        if let Value::Closure(c) = self.stack[at] {
            let nargs = self.top - at - 1;
            return self.call_or_collect(self.top, move |vm| {
                vm.push_lua(c, at, nargs, -1, Ret::Values, false)
            });
        }
        self.charge_steps(1)?;
        if let Some(f) = self.frames.last_mut() {
            f.pc = at;
        }
        Ok(Called::Lua)
    }

    /// What a library function asked for besides returning and calling: to
    /// resume or leave a coroutine, close one.
    #[inline(never)]
    fn builtin_flow(&mut self, func: usize, nres: i32, ret: Ret) -> Result<Called, RtError> {
        let Some(request) = self.request.take() else {
            return Err(RtError::msg(
                "moonlet: a library function asked for nothing".into(),
            ));
        };
        match request {
            Request::Resume { co, base, n, wrap } => {
                match self.do_resume(co, base, n, func, nres, ret, wrap)? {
                    Some(Called::Host) => Ok(Called::Host),
                    Some(_) => Ok(Called::Lua),
                    None => Ok(Called::Done),
                }
            }
            Request::Yield { base, n } => self.do_yield(base, n, func, nres, ret),
            Request::Close { co } => self.do_close(co, func, nres, ret),
        }
    }

    #[inline(always)]
    pub(crate) fn push_cont(
        &mut self,
        func: usize,
        nres: i32,
        ret: Ret,
        cont: Cont,
        at: usize,
    ) -> Result<(), RtError> {
        if self.frames.len() >= MAX_FRAMES && !self.handler_room() {
            return Err(self.overflow());
        }
        // Reserve both slots together. A built-in may already have moved
        // its arguments (xpcall), so collect here with the continuation
        // still visible, before either push.
        if self.frames.len() == self.frames.capacity()
            || self.conts.len() == self.conts.capacity()
            || matches!(cont, Cont::Lib(_))
        {
            let room = |vm: &mut Vm| -> Result<(), RtError> {
                if vm.frames.len() == vm.frames.capacity() || vm.conts.len() == vm.conts.capacity()
                {
                    vm.heap
                        .mem
                        .grow_frames(&mut vm.frames, Some(&mut vm.conts), 1)?;
                }
                let owned = cont.owned();
                if owned > 0 {
                    vm.heap.mem.charge(owned)?;
                }
                Ok(())
            };
            if let Err(e) = room(self) {
                let roots = self.keep_values(|out| cont.values(out));
                let result = self.second_try(e, None, room);
                self.registry.truncate(roots);
                result?;
            }
        }
        let guards = self.guards().with(false, Some(&cont));
        self.frames.push(Frame {
            func,
            base: func + 1,
            pc: 0,
            nres,
            guards,
            ret,
            kind: Kind::Cont { at: at as u32 },
        });
        self.conts.push(cont);
        Ok(())
    }

    /// Moves `n` results from `src` to `func`, adjusts them to `nres`, and
    /// does what `ret` says. Inline: one result to a caller that wants one,
    /// the commonest (as C Lua's `moveresults`), costs a copy; the rest is
    /// out of line.
    #[inline(always)]
    pub(crate) fn finish_call(&mut self, func: usize, src: usize, n: usize, nres: i32, ret: Ret) {
        if let (Ret::Values, 1, 1) = (ret, n, nres)
            && let (Some(&v), true) = (self.stack.get(src), func < self.stack.len())
        {
            self.stack[func] = v;
            self.top = func + 1;
            return;
        }
        self.finish_call_rest(func, src, n, nres, ret);
    }

    /// `finish_call` but for one result to one wanted.
    #[inline(never)]
    fn finish_call_rest(&mut self, func: usize, src: usize, n: usize, nres: i32, ret: Ret) {
        match ret {
            Ret::Values => {
                // As many as the caller wants (C Lua's `moveresults`); a
                // few one by one, down the stack (so in order), as a call
                // of `memmove` costs more than they do.
                let moved = if nres < 0 { n } else { n.min(nres as usize) };
                let few = src > func && moved <= 4;
                match if few {
                    self.stack.get_mut(func..src + moved)
                } else {
                    None
                } {
                    Some(w) => {
                        let d = src - func;
                        for i in 0..moved {
                            w[i] = w[d + i];
                        }
                    }
                    None if src != func => self.stack.copy_within(src..src + moved, func),
                    None => {}
                }
                // Charged without a check: the next instruction that checks
                // stops the script, one copy later at most.
                if n > VALUES_PER_STEP {
                    self.steps = self.steps.saturating_sub((n / VALUES_PER_STEP) as i64);
                }
                if nres < 0 {
                    self.top = func + n;
                } else {
                    let want = nres as usize;
                    for i in n..want {
                        self.stack[func + i] = Value::Nil;
                    }
                    self.top = func + want;
                }
            }
            Ret::Store(dst) => {
                self.stack[dst] = if n > 0 { self.stack[src] } else { Value::Nil };
            }
            Ret::Cond { k } => {
                let truth = n > 0 && self.stack[src].truthy();
                if truth != k
                    && let Some(f) = self.frames.last_mut()
                {
                    f.pc += 1;
                }
            }
            Ret::Discard => {}
            Ret::Finalizer { top, oldpc } => {
                self.top = top as usize;
                // A hook may already have traced the next instruction.
                // Returning to pc - 1 would trace its line again.
                self.hook.oldpc = oldpc;
            }
            Ret::Again { top } => {
                if let Some(f) = self.frames.last_mut() {
                    f.pc = f.pc.saturating_sub(1);
                }
                self.top = top as usize;
                if self.hook.mask != 0 && self.hooks_allowed() {
                    self.hook_redo();
                }
            }
            Ret::Hook { top, event, .. } => {
                self.top = top as usize;
                self.hook_returned(event, true);
            }
            Ret::Concat { a, b, total } => {
                let (a, b, total) = (a as usize, b as usize, total as usize);
                // The metamethod joined the last two of `total` values.
                let v = if n > 0 { self.stack[src] } else { Value::Nil };
                self.stack[b + total - 2] = v;
                // The loop resumes the concatenation (see `resume_concat`).
                self.concat_pending = Some((a, b, total - 1));
            }
        }
    }

    // ---- returns ----

    /// The Lua frame on top returns `n` values from `src`.
    #[inline]
    fn return_from_lua(&mut self, src: usize, n: usize) {
        let Some(frame) = self.frames.pop() else {
            return;
        };
        self.close_upvals(frame.base.min(frame.func + 1));
        if self.hook.mask != 0 {
            self.rethook();
        }
        self.finish_call(frame.func, src, n, frame.nres, frame.ret);
    }

    /// A library function returns `n` values from `src` to `func`, with
    /// what a hook asks for (`native_return_hooked`).
    #[inline]
    pub(crate) fn native_return(
        &mut self,
        func: usize,
        src: usize,
        n: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<Called, RtError> {
        // The frame driving finalizers has no corresponding call event.
        if self.hook.mask != 0 && !matches!(ret, Ret::Finalizer { .. }) {
            return self.native_return_hooked(func, src, n, nres, ret);
        }
        self.finish_call(func, src, n, nres, ret);
        Ok(Called::Done)
    }

    /// The continuation frame on top runs with the results of its call.
    fn resume_cont(&mut self) -> Result<Called, RtError> {
        let Some(Frame {
            kind: Kind::Cont { at },
            base,
            ..
        }) = self.frames.last()
        else {
            return Ok(Called::Done);
        };
        let (at, base) = (*at as usize, *base);
        // Take the state out while it runs. The next continuation is in
        // place before any call is made.
        let Some(slot) = self.conts.last_mut() else {
            return Ok(Called::Done);
        };
        let cont = std::mem::replace(slot, Cont::Running);
        let owned = cont.owned();
        let n = self.top.saturating_sub(at);
        let flow = match cont {
            Cont::Lib(lib) => {
                // A callback can change even the library's arguments
                // (debug.setlocal). Keep its own values visible until
                // the next continuation takes over.
                let roots = self.keep_values(|out| lib.values(out));
                let flow = crate::stdlib::resume(self, lib, base, at, n);
                self.registry.truncate(roots);
                if !matches!(flow, Ok(Flow::Call(_))) {
                    self.heap.mem.release(owned);
                }
                flow?
            }
            Cont::HookCall { .. } | Cont::HookRet { .. } => {
                return self.after_hook_stand_in(cont);
            }
            Cont::Unwind(catcher) => {
                let Some(error) = self.unwinding.pop() else {
                    return Err(RtError::msg("moonlet: lost error".into()));
                };
                self.frames.pop();
                self.conts.pop();
                self.charge_string_work()?;
                self.unwind_frames(error, catcher)?;
                return Ok(if self.pending.is_some() {
                    Called::Host
                } else {
                    Called::Lua
                });
            }
            cont => self.run_cont(cont, base, at, n)?,
        };
        match flow {
            Flow::Return(n) => match self.frames.pop() {
                Some(frame) => {
                    self.heap.mem.pop_cont(&mut self.conts);
                    self.native_return(frame.func, frame.base, n, frame.nres, frame.ret)
                }
                None => Ok(Called::Done),
            },
            // It asks again: its frame stays, at the new call. So do the
            // frame's counts: what asks again lets a yield through, or
            // not, as before.
            Flow::Call(at) => {
                debug_assert_eq!(
                    self.guards(),
                    self.guards_below().with(false, Some(&self.then))
                );
                if let Some(Frame {
                    kind: Kind::Cont { at: a },
                    ..
                }) = self.frames.last_mut()
                {
                    *a = at as u32;
                }
                // A library can pass the same box straight on.
                let next = self.then.owned();
                if next < owned {
                    self.heap.mem.release(owned - next);
                }
                if next > owned {
                    let then = std::mem::replace(&mut self.then, Cont::Running);
                    let roots = self.keep_values(|out| then.values(out));
                    self.then = then;
                    let result =
                        self.or_collect(None, |vm| Ok(vm.heap.mem.charge(next - owned)?));
                    self.registry.truncate(roots);
                    if let Err(e) = result {
                        self.heap.mem.release(owned);
                        self.then = Cont::Running;
                        return Err(e);
                    }
                }
                // In its place comes the `Running` left there.
                if let Some(c) = self.conts.last_mut() {
                    std::mem::swap(c, &mut self.then);
                }
                self.call_requested(at)
            }
            Flow::Request => Err(RtError::msg(
                "moonlet: a continuation asked to switch threads".into(),
            )),
        }
    }

    /// The hook a stand-in frame waited for returned: the library function
    /// is called now, or its results go to its caller.
    fn after_hook_stand_in(&mut self, cont: Cont) -> Result<Called, RtError> {
        let Some(frame) = self.frames.pop() else {
            return Ok(Called::Done);
        };
        self.heap.mem.pop_cont(&mut self.conts);
        let (func, nres, ret) = (frame.func, frame.nres, frame.ret);
        match cont {
            Cont::HookCall { nargs } => {
                let Value::Native(n) = self.stack[func] else {
                    return Err(RtError::msg(
                        "moonlet: a hooked call lost its function".into(),
                    ));
                };
                match self.heap.native(n).kind.clone() {
                    // Its hook has run, so it alone is called again.
                    NativeKind::Builtin(f) => self.call_or_collect(func + 1 + nargs, move |vm| {
                        vm.call_builtin_now(f, n, func, nargs, nres, ret, false)
                    }),
                    NativeKind::Host(_) => {
                        self.request_host(n, func, nargs, nres, ret);
                        Ok(Called::Host)
                    }
                }
            }
            Cont::HookRet { n } => {
                if self.hook.mask != 0 {
                    self.rethook();
                }
                self.finish_call(func, frame.base, n, nres, ret);
                Ok(Called::Done)
            }
            _ => Ok(Called::Done),
        }
    }

    fn run_cont(&mut self, cont: Cont, base: usize, at: usize, n: usize) -> Result<Flow, RtError> {
        match cont {
            Cont::Pcall | Cont::Xpcall { .. } => {
                // true, then the results.
                self.or_collect(None, move |vm| {
                    vm.ensure_stack(base + n + 1 + MIN_NATIVE_STACK)
                })?;
                // As in finish_call, avoid a memmove for one result.
                if n == 1 {
                    self.stack[base + 1] = self.stack[at];
                } else if n != 0 {
                    self.stack.copy_within(at..at + n, base + 1);
                }
                self.stack[base] = Value::Bool(true);
                Ok(Flow::Return(n + 1))
            }
            Cont::Handler { depth, .. } => {
                // The message handler returned: now unwind to its xpcall,
                // closing variables on the way.
                let value = if n > 0 { self.stack[at] } else { Value::Nil };
                self.error_slot = Value::Nil;
                self.pop_for_unwind();
                Err(RtError::handled(depth as usize, value))
            }
            // The first four `resume_cont` handles; the others never run.
            Cont::Lib(_)
            | Cont::Unwind(_)
            | Cont::HookCall { .. }
            | Cont::HookRet { .. }
            | Cont::Running
            | Cont::Raised => Ok(Flow::Return(0)),
            Cont::Finalize => {
                self.or_collect(None, move |vm| vm.ensure_stack(at + 2 + MIN_NATIVE_STACK))?;
                let Some((f, o)) = self.next_finalizer() else {
                    return Ok(Flow::Return(0));
                };
                self.stack[at] = f;
                self.stack[at + 1] = o;
                Ok(self.call_then(at, 1, Cont::Finalize))
            }
            Cont::Tostring => {
                // A string, or a number written as one.
                let v = if n > 0 { self.stack[at] } else { Value::Nil };
                let v = match v {
                    Value::Str(_) => v,
                    Value::Int(_) | Value::Float(_) => {
                        let text = self.tostring_basic(v).unwrap_or_default();
                        self.or_collect(None, |vm| vm.new_string(&text))?
                    }
                    _ => return Err(self.rt_msg("'__tostring' must return a string")),
                };
                self.stack[base] = v;
                Ok(Flow::Return(1))
            }
            Cont::Resume | Cont::Yield => {
                self.or_collect(None, move |vm| vm.ensure_stack(base + n + MIN_NATIVE_STACK))?;
                self.stack.copy_within(at..at + n, base);
                Ok(Flow::Return(n))
            }
            Cont::Wrap => {
                // `true` first: the coroutine's results follow it.
                let k = n.saturating_sub(1);
                self.or_collect(None, move |vm| vm.ensure_stack(base + k + MIN_NATIVE_STACK))?;
                self.stack.copy_within(at + 1..at + 1 + k, base);
                Ok(Flow::Return(k))
            }
        }
    }

    // ---- errors ----

    /// Turns an error into the value a `pcall` returns.
    pub(crate) fn error_value(&mut self, e: RtError) -> Value {
        self.error_value_of(&e)
    }

    /// The Lua value of an error, which stays as it is.
    pub(crate) fn error_value_of(&mut self, e: &RtError) -> Value {
        match &*e.0 {
            Raised::Value(v) | Raised::Handled { value: v, .. } => *v,
            Raised::Closing => Value::Nil,
            Raised::Formatted(bytes) => self
                .or_collect(None, |vm| vm.new_string(bytes))
                .unwrap_or(self.memory_value()),
            Raised::Msg(m) => self
                .or_collect(None, |vm| vm.message_string(m))
                .unwrap_or(self.memory_value()),
            Raised::Memory => self.memory_value(),
            Raised::Steps => self
                .new_string(b"too many steps")
                .unwrap_or(self.memory_value()),
            Raised::Host(e) => self
                .or_collect(None, |vm| {
                    let text;
                    let msg = match &**e {
                        crate::Error::RuntimeError(m)
                        | crate::Error::SyntaxError { message: m, .. } => m.as_bytes(),
                        other => {
                            text = crate::heap::Bytes::utf8(&vm.heap.mem, format_args!("{other}"))?;
                            &text
                        }
                    };
                    vm.new_string(msg)
                })
                .unwrap_or(self.memory_value()),
        }
    }

    /// Stop at the first protected call or thread boundary. A closer
    /// already knows the answer for all the frames below it.
    fn catcher(&self, floor: usize) -> Catcher {
        let mut conts = self.conts.iter().enumerate().rev();
        for frame in self.frames.iter().skip(floor).rev() {
            match frame.kind {
                Kind::CoBase => return Catcher::Coroutine,
                Kind::Boundary => break,
                Kind::Lua { .. } => continue,
                Kind::Cont { .. } => {}
            }
            let Some((i, cont)) = conts.next() else { break };
            match cont {
                Cont::Xpcall { .. } => return Catcher::Xpcall(i as u32),
                Cont::Unwind(catcher) => return *catcher,
                Cont::Pcall
                | Cont::Handler { .. }
                | Cont::Finalize
                | Cont::Lib(crate::stdlib::LibCont::Load(_)) => break,
                _ => {}
            }
        }
        Catcher::Protected
    }

    fn discard_from(&mut self, level: usize) {
        self.close_upvals(level);
        while self.tbc.last().is_some_and(|&s| s >= level) {
            self.tbc.pop();
        }
    }

    /// A handler failed, either on entry or while running. Memory errors
    /// still go straight to the nearest protected call (§2.3).
    fn handler_failed(&mut self, depth: usize, e: RtError) -> RtError {
        self.error_slot = Value::Nil;
        if matches!(*e.0, Raised::Memory | Raised::Steps) {
            return e;
        }
        match self.new_string(b"error in error handling") {
            Ok(value) => RtError::handled(depth, value),
            Err(memory) => memory,
        }
    }

    /// Pops a frame for unwinding, closing what it holds.
    #[inline(always)]
    fn pop_for_unwind(&mut self) {
        let Some(frame) = self.frames.last() else {
            return;
        };
        let (base, func, is_cont) = (
            frame.base,
            frame.func,
            matches!(frame.kind, Kind::Cont { .. }),
        );
        self.discard_from(base.min(func));
        self.frames.pop();
        if is_cont {
            if matches!(self.conts.last(), Some(Cont::Unwind(_))) {
                self.unwinding.pop();
            }
            self.heap.mem.pop_cont(&mut self.conts);
        }
    }

    /// Unwinds frames for `e` to what catches it: a `pcall` (which then
    /// returns `false, error`), the `xpcall` whose message handler ran
    /// where the error happened, a finalizer's continuation, the bottom of
    /// a coroutine, or the boundary frame. Before a frame goes, its
    /// to-be-closed variables are closed with the error, as calls the
    /// unwinding goes on after. `Ok` means the VM goes on: the error was
    /// caught, or a `__close` runs.
    fn unwind(&mut self, e: RtError) -> Result<(), RtError> {
        // Work done on the error's way here, as naming a function for its
        // message, is charged before anything can catch the error: past
        // the step limit, that error stands instead.
        let mut e = match self.charge_string_work() {
            Ok(()) => e,
            Err(steps) => steps,
        };
        let mut raised_by = self.raised_by.take();
        // Again from here after an error leaves a coroutine through `wrap`:
        // the resumer may have an `xpcall` of its own. And with a new error
        // raised on the way.
        'threads: loop {
            self.no_retry = false;
            // Short strings are interned. Raising the memory message again
            // has the same effect as the original allocation failure.
            if matches!(*e.0, Raised::Value(Value::Str(s)) if s == self.memory_message) {
                *e.0 = Raised::Memory;
            }
            let catchable = !matches!(*e.0, Raised::Steps);
            // A new error, not one on its way to an `xpcall` or a close.
            let fresh = catchable && !matches!(*e.0, Raised::Handled { .. } | Raised::Closing);
            // While a coroutine is closed, its frames below this catch
            // nothing.
            let floor = self.closing_floor();
            let catcher = match *e.0 {
                Raised::Handled { depth, .. } => Catcher::Xpcall(depth as u32),
                Raised::Closing | Raised::Steps => Catcher::Protected,
                _ => self.catcher(floor.unwrap_or(0)),
            };
            if fresh {
                if !matches!(*e.0, Raised::Memory)
                    && let Catcher::Xpcall(depth) = catcher
                    && let Some(&Cont::Xpcall { handler }) = self.conts.get(depth as usize)
                {
                    let v = self.error_value(e);
                    if self.heap.raw_eq(v, self.memory_value()) {
                        e = RtError::memory();
                        continue 'threads;
                    }
                    self.error_slot = v;
                    let at = self.live_top(None);
                    self.starting_handler = true;
                    let room = at + 2 + MIN_NATIVE_STACK;
                    let started = self
                        .or_collect(None, move |vm| vm.ensure_stack(room))
                        .and_then(|()| {
                            let handler_cont = Cont::Handler { depth, raised_by };
                            // Growing the frame vectors may clear unused slots.
                            // Xpcall and error_slot root both values until then.
                            self.push_cont(at, -1, Ret::Values, handler_cont, at)?;
                            if let Some(frame) = self.frames.last_mut() {
                                frame.guards.flags |= Guards::HANDLER;
                            }
                            self.stack[at] = handler;
                            self.stack[at + 1] = v;
                            self.call_or_collect(at + 2, move |vm| {
                                vm.call_value(at, 1, -1, Ret::Values)
                            })
                        });
                    self.starting_handler = false;
                    match started {
                        Ok(_) => return Ok(()),
                        Err(err) => {
                            e = self.handler_failed(depth as usize, err);
                            continue 'threads;
                        }
                    }
                }
                // A coroutine that nothing in it catches the error dies as
                // it is, without unwinding: its to-be-closed variables wait
                // for `coroutine.close`.
                if floor.is_none() && self.current != 0 && matches!(catcher, Catcher::Coroutine) {
                    match self.coroutine_failed(e, raised_by) {
                        Ok(None) => return Ok(()),
                        Ok(Some(again)) | Err(again) => {
                            // Raised again in the resumer, by the `wrap`
                            // function that is in its frames already.
                            raised_by = None;
                            e = again;
                            continue 'threads;
                        }
                    }
                }
            }
            match self.unwind_frames(e, catcher) {
                Ok(()) => return Ok(()),
                Err(again) => {
                    if self
                        .frames
                        .last()
                        .is_none_or(|f| matches!(f.kind, Kind::Boundary))
                    {
                        return Err(again);
                    }
                    e = again;
                    raised_by = None;
                }
            }
        }
    }

    /// Continue after each successful close without looking for a handler
    /// again. A failure on the way replaces the error at the new top.
    fn unwind_frames(&mut self, e: RtError, catcher: Catcher) -> Result<(), RtError> {
        let mut floor = self.closing_floor();
        let catchable = !matches!(*e.0, Raised::Steps);
        let fresh = catchable && !matches!(*e.0, Raised::Handled { .. } | Raised::Closing);
        loop {
            let Some(frame) = self.frames.last() else {
                return Err(e);
            };
            let fi = self.frames.len() - 1;
            let catches = fresh && !floor.is_some_and(|f| fi < f);
            let is_cont = matches!(frame.kind, Kind::Cont { .. });
            let cont = if is_cont { self.conts.last() } else { None };
            return match (&frame.kind, cont) {
                (Kind::Boundary, _) => Err(e),
                (Kind::CoBase, _) => match self.coroutine_failed(e, None) {
                    Ok(None) => Ok(()),
                    // Raised again in the resumer, by the `wrap`
                    // function that is in its frames already.
                    Ok(Some(again)) | Err(again) => Err(again),
                },
                (Kind::Cont { .. }, Some(Cont::Pcall)) if catches => {
                    let base = frame.base;
                    self.discard_from(base);
                    let v = self.error_value(e);
                    self.deliver_failure(v)
                }
                // An error in `load`'s reader: `load` returns nil and
                // the error, as in C Lua.
                (Kind::Cont { .. }, Some(Cont::Lib(crate::stdlib::LibCont::Load(_))))
                    if catches =>
                {
                    let base = frame.base;
                    self.discard_from(base);
                    let v = self.error_value(e);
                    self.deliver_results(Value::Nil, v)
                }
                (Kind::Cont { .. }, Some(Cont::Xpcall { .. }))
                    if (catches && matches!(*e.0, Raised::Memory))
                        || matches!(*e.0, Raised::Handled { depth, .. } if depth + 1 == self.conts.len()) =>
                {
                    let base = frame.base;
                    self.discard_from(base);
                    let v = self.error_value(e);
                    self.deliver_failure(v)
                }
                (Kind::Cont { at }, Some(Cont::Finalize)) if catches => {
                    // An error in a finalizer is a warning; then as if
                    // it had returned nothing.
                    let (base, at) = (frame.base, *at as usize);
                    self.discard_from(base);
                    let v = self.error_value(e);
                    self.warn_error(v);
                    self.top = at;
                    Ok(())
                }
                (Kind::Cont { .. }, Some(Cont::Handler { depth, .. })) if catches => {
                    // The message handler failed itself.
                    let depth = *depth as usize;
                    self.pop_for_unwind();
                    Err(self.handler_failed(depth, e))
                }
                _ => {
                    // Before a frame goes, its to-be-closed variables
                    // are closed, each with the error.
                    let low = frame.func.min(frame.base);
                    if catchable && self.tbc.last().is_some_and(|&s| s >= low) {
                        self.close_for_unwind(e, catcher)
                    } else {
                        self.pop_for_unwind();
                        if floor.is_some_and(|f| self.frames.len() < f) {
                            floor = Some(self.frames.len());
                            self.set_closing_floor(floor);
                        }
                        continue;
                    }
                }
            };
        }
    }

    /// The `pcall` or `xpcall` on top returns `false, v`.
    fn deliver_failure(&mut self, v: Value) -> Result<(), RtError> {
        self.deliver_results(Value::Bool(false), v)
    }

    /// The frame on top, which caught an error, returns `first, v`.
    fn deliver_results(&mut self, first: Value, v: Value) -> Result<(), RtError> {
        crate::cov::hit_str("unwind: caught");
        let Some(frame) = self.frames.last() else {
            return Ok(());
        };
        let base = frame.base;
        self.stack[base] = first;
        self.stack[base + 1] = v;
        if let Some(frame) = self.frames.pop() {
            self.heap.mem.pop_cont(&mut self.conts);
            if self.hook.redo as usize > self.frames.len() {
                self.hook.redo = 0;
            }
            // A host's hook is called from the loop (`pending`).
            self.native_return(frame.func, frame.base, 2, frame.nres, frame.ret)?;
        }
        Ok(())
    }

    /// Calls `__close` for the last to-be-closed variable, with the error
    /// `e`, which unwinding takes up again when the call returns.
    fn close_for_unwind(&mut self, e: RtError, catcher: Catcher) -> Result<(), RtError> {
        crate::cov::hit_str("unwind: close");
        let Some(slot) = self.tbc.pop() else {
            return Err(e);
        };
        self.close_upvals(slot);
        let at = self.meta_slot();
        // Growing the continuation can collect. Root the original error
        // first and make its Lua string only after the last such growth.
        self.unwinding.push(e);
        if let Err(e) = self.push_cont(at, 0, Ret::Discard, Cont::Unwind(catcher), at + 1) {
            self.unwinding.pop();
            return Err(e);
        }
        let Some(e) = self.unwinding.pop() else {
            return Err(RtError::msg("moonlet: lost error".into()));
        };
        let error = self.error_value_of(&e);
        self.unwinding.push(e);
        let v = self.stack[slot];
        self.stack[at + 1] = self.metamethod(v, self.event(Event::Close));
        self.stack[at + 2] = v;
        self.stack[at + 3] = error;
        self.call_or_collect(at + 4, move |vm| vm.call_value(at + 1, 2, -1, Ret::Values))?;
        Ok(())
    }

    /// While the running coroutine is closed, how many of its own frames
    /// are left: those catch nothing.
    fn closing_floor(&self) -> Option<usize> {
        self.info.get(self.current as usize).and_then(|i| i.closing)
    }

    fn set_closing_floor(&mut self, floor: Option<usize>) {
        if let Some(i) = self.info.get_mut(self.current as usize) {
            i.closing = floor;
        }
    }

    // ---- finalizers and warnings ----

    /// Collection is shared by all threads. A finalizer can be waiting
    /// in a resumer, even across a call back into Lua from the host.
    pub(crate) fn in_finalizer(&self) -> bool {
        self.guards().finalizers > 0
            || self.resume_chain.iter().any(|&id| {
                self.saved(id)
                    .and_then(|s| s.frames.last())
                    .is_some_and(|f| f.guards.finalizers > 0)
            })
    }

    /// The counts a frame pushed now starts from: those of the top frame.
    fn guards(&self) -> Guards {
        self.frames.last().map_or(Guards::default(), |f| f.guards)
    }

    /// Those of the frame below the top one, for a check in tests.
    fn guards_below(&self) -> Guards {
        let below = self.frames.len().checked_sub(2);
        below.map_or(Guards::default(), |i| self.frames[i].guards)
    }

    /// The next finalizer to run and its object: those whose metatable
    /// has no `__gc` any more are passed over.
    fn next_finalizer(&mut self) -> Option<(Value, Value)> {
        while let Some(t) = self.heap.tobefnz.pop_front() {
            if self.heap.tobefnz.is_empty() && self.heap.finobj.is_empty() {
                self.heap.mem.reserved -= self.heap.tobefnz.capacity() * size_of::<TableRef>();
                self.heap.tobefnz = Default::default();
            }
            let o = Value::Table(t);
            let key = self.heap.gc_key?;
            let f = match self.heap.table(t).meta {
                Some(m) => self.raw_get(m, Value::Str(key)),
                None => Value::Nil,
            };
            if f.is_nil() {
                continue;
            }
            if !f.is_function() && self.metamethod(f, self.event(Event::Call)).is_nil() {
                self.warn_finalizer(format_args!(
                    "attempt to call a {} value (metamethod '__gc')",
                    self.type_name_of(f)
                ));
                continue;
            }
            return Some((f, o));
        }
        None
    }

    /// Starts the finalizers waiting, one after another, on top of the
    /// frame that runs; unless one is running already. Above the values
    /// that run up to the top, for an instruction or a library function to
    /// count them, and with the top put back after it, as for a hook.
    fn start_finalizers(&mut self) -> Result<(), RtError> {
        crate::cov::hit_str("gc: finalizers");
        if self.in_finalizer() || self.heap.tobefnz.is_empty() {
            return Ok(());
        }
        // It collects for itself: the instruction before is done. And
        // before a finalizer leaves its list, or it would never run.
        let at = self.live_top(None);
        self.or_collect(None, move |vm| vm.ensure_stack(at + 3 + MIN_NATIVE_STACK))?;
        let ret = Ret::Finalizer {
            oldpc: self.hook.oldpc,
            top: self.top as u32,
        };
        // Let the frame loop dispatch even the first call. It can give
        // control back to the host before the continuation runs again.
        self.push_cont(at, 0, ret, Cont::Finalize, at + 1)
    }

    /// `Lua::close`, as C Lua's `lua_close`: the state is closed (no more
    /// tables are registered for finalization), and the finalizers of all
    /// registered tables, reachable or not, start as a call from the host:
    /// a boundary frame, and on it the finalizers one after another. The
    /// boundary frame's results start at the place returned.
    pub(crate) fn start_close(&mut self) -> Result<usize, RtError> {
        let at = self.live_top(None);
        self.ensure_stack(at + 3 + MIN_NATIVE_STACK)?;
        let guards = self.guards().with(true, None);
        self.heap.mem.push_frame(
            &mut self.frames,
            Frame {
                func: at,
                base: at,
                pc: 0,
                nres: -1,
                guards,
                ret: Ret::Values,
                kind: Kind::Boundary,
            },
        )?;
        self.closed = true;
        self.heap.separate_all();
        self.top = at;
        if let Err(e) = self.start_finalizers() {
            self.unwind_entry(e)?;
        }
        Ok(at)
    }

    /// Sends a warning to the host, if warnings are on.
    pub(crate) fn warning(&self, msg: &[u8]) -> Result<(), RtError> {
        if self.warn_on
            && let Some(f) = &self.warn_fn
        {
            match std::str::from_utf8(msg) {
                Ok(text) => f(text),
                Err(_) => {
                    let text = crate::heap::Bytes::utf8(
                        &self.heap.mem,
                        format_args!("{}", crate::text::Lossy(msg)),
                    )?;
                    f(std::str::from_utf8(&text).map_err(|_| RtError::memory())?);
                }
            }
        }
        Ok(())
    }

    fn warn_error(&self, v: Value) {
        let msg = match v {
            Value::Str(s) => self.heap.bytes(s),
            _ => b"error object is not a string",
        };
        self.warn_finalizer(format_args!("{}", crate::text::Lossy(msg)));
    }

    fn warn_finalizer(&self, error: std::fmt::Arguments<'_>) {
        if self.warn_on
            && let Some(f) = &self.warn_fn
        {
            // The error itself may have exhausted the memory limit.
            let text =
                crate::heap::Bytes::utf8(&self.heap.mem, format_args!("error in __gc ({error})"));
            f(text
                .as_deref()
                .ok()
                .and_then(|s| std::str::from_utf8(s).ok())
                .unwrap_or("error in __gc (not enough memory)"));
        }
    }

    // ---- running ----

    /// Runs until the boundary frame on top has its results, or until the
    /// host must call one of its functions.
    #[inline(always)]
    pub(crate) fn run(&mut self) -> Result<Exit, RtError> {
        loop {
            let result = if self.heap.tobefnz.is_empty()
                && self.concat_pending.is_none()
                && self.steps >= 0
                && self.hook.mask == 0
            {
                match self.run_top::<false>() {
                    Ok(Some(exit)) => return Ok(exit),
                    Ok(None) => self.run_frames(false),
                    Err(e) => Err(e),
                }
            } else {
                self.run_frames(true)
            };
            match result {
                Ok(exit) => return Ok(exit),
                Err(e) => {
                    self.unwind(e)?;
                    if self.pending.is_some() {
                        return Ok(Exit::HostCall);
                    }
                }
            }
        }
    }

    /// The steps of a slice are used up, between two instructions. Past the
    /// step limit, an error. Else the pausable call pauses, if it is its
    /// own code that runs (not another coroutine's, not a host function's
    /// callback); if not, it gets a few more steps and the question comes
    /// again.
    fn slice_ended(&mut self) -> Result<(), RtError> {
        if self.steps < -self.slack {
            return Err(RtError::steps());
        }
        let own = self.pause_thread == Some(self.current)
            && self.frames.last().is_some_and(|f| f.guards.pausable())
            && self
                .info
                .get(self.current as usize)
                .is_some_and(|i| i.closing.is_none());
        if own {
            let me = self.current;
            self.info[me as usize].status = crate::coro::Status::Paused;
            self.paused = true;
            self.pause_thread = None;
            // The rest of this resume runs on the step limit alone.
            self.steps = self.steps.saturating_add(self.slack);
            self.slack = 0;
            return self.back_to_resumer(Value::Bool(true), &[]);
        }
        let grace = self.slack.min(1000);
        self.steps += grace;
        self.slack -= grace;
        Ok(())
    }

    /// Charges the full collection that follows a memory error as an
    /// explicit one is charged. False past the step limit: then there is
    /// no collection, the error stands, and the next charge stops the
    /// script.
    pub(crate) fn emergency_collection(&mut self, end: Option<usize>) -> bool {
        // As in collect_for_host, reclaim newly released roots once.
        // Following a whole chain of callbacks would take a sweep per link.
        for _ in 0..2 {
            if self.host_depth != 0 {
                let cost = self.heap.mem.total() / crate::stdlib::BYTES_PER_STEP;
                self.steps = self.steps.saturating_sub(cost as i64);
                if self.steps < -self.slack {
                    return false;
                }
            }
            self.start_cycle();
            // Keep the order of registration across a retry. Finalizable
            // objects cannot free space this cycle anyway. With automatic
            // GC stopped, emergency cycles are the only ones that can
            // schedule their finalizers, so let them do so.
            if !self.gc_stopped {
                let mut work = self.heap.finobj.len();
                for i in 0..self.heap.finobj.len() {
                    self.heap.mark_table(self.heap.finobj[i]);
                    work += self.heap.trace_batch(&mut self.ephemerons, &self.info);
                }
                self.steps = self.steps.saturating_sub((work / GC_UNITS_PER_STEP) as i64);
            }
            if !self.finish_collection(end) {
                break;
            }
        }
        true
    }

    /// What `f` gives; out of memory, once more after a collection. For
    /// what an instruction does after it changed something: run again from
    /// its beginning (`again`), it would read what it changed. `f` makes no
    /// call; the live slots end at `end`, as for `collect_from`.
    ///
    /// `f` takes its values by `move` and is `Copy`: borrowed, they would be
    /// written to memory each time, for a second try that hardly ever comes.
    #[inline(always)]
    pub(crate) fn or_collect<T>(
        &mut self,
        end: Option<usize>,
        f: impl Fn(&mut Vm) -> Result<T, RtError> + Copy,
    ) -> Result<T, RtError> {
        match f(self) {
            Ok(v) => Ok(v),
            // Taken apart here, or the result above would go through memory.
            Err(e) => {
                let v = self.second_try(e, end, f)?;
                Ok(v)
            }
        }
    }

    /// `or_collect` for an `f` that makes a call: it is made once more if
    /// it could not begin, or was a library function that failed, but not
    /// for the error of something called from there, which has left a frame.
    #[inline]
    pub(crate) fn call_or_collect(
        &mut self,
        end: usize,
        f: impl Fn(&mut Vm) -> Result<Called, RtError> + Copy,
    ) -> Result<Called, RtError> {
        let place = (self.current, self.frames.len());
        match f(self) {
            Err(e) if place == (self.current, self.frames.len()) => {
                self.second_try(e, Some(end), f)
            }
            r => r,
        }
    }

    #[cold]
    #[inline(never)]
    fn second_try<T>(
        &mut self,
        e: RtError,
        end: Option<usize>,
        f: impl Fn(&mut Vm) -> Result<T, RtError> + Copy,
    ) -> Result<T, RtError> {
        let r = if self.collected_for(&e, end) {
            f(self)
        } else {
            Err(e)
        };
        self.no_retry = r.is_err();
        r
    }

    /// Whether what failed with `e` may be tried again: `e` is a memory
    /// error that had no second try yet, and a collection, paid for, has
    /// made what room there is. A second try that succeeds takes `no_retry`
    /// back.
    fn collected_for(&mut self, e: &RtError, end: Option<usize>) -> bool {
        if !matches!(*e.0, Raised::Memory) || std::mem::replace(&mut self.no_retry, true) {
            return false;
        }
        self.raised_by = None;
        self.emergency_collection(end)
    }

    /// `run_lua` stopped with `e`. Out of memory, the instruction that
    /// failed runs once more after a collection, if it failed itself: then
    /// its frame is on top, as it was. A call it made has left a frame of
    /// its own there, or has had its second try already; so has a switch to
    /// another thread. So whatever an instruction changes before it can run
    /// out of memory, its second run must not read, and the script not see;
    /// anything else goes through `or_collect`.
    #[cold]
    #[inline(never)]
    fn again(&mut self, e: RtError) -> Result<Next, RtError> {
        let (fi, base, pc, op) = match self.frames.last() {
            Some(Frame {
                kind: Kind::Lua { closure, .. },
                base,
                pc: pc @ 1..,
                ..
            }) => {
                let code = &self.heap.closure(*closure).proto.code;
                (self.frames.len() - 1, *base, *pc, code[*pc - 1])
            }
            _ => return Err(e),
        };
        self.second_try(e, None, move |vm| vm.slow_step(op, base, fi, pc))
    }

    // The first frame after a host call is usually Lua. run_lua itself
    // checks the frame kind and hands back any other frame unchanged.
    #[inline(always)]
    fn run_top<const TRACE: bool>(&mut self) -> Result<Option<Exit>, RtError> {
        // Keep the stack pointer and length in registers while Lua runs.
        // run_lua lends the stack back for any slow instruction.
        let mut stack = std::mem::take(&mut self.stack);
        let next = self.run_lua::<TRACE>(&mut stack);
        drop(std::mem::replace(&mut self.stack, stack));
        match next {
            Err(e) => Ok(match self.again(e)? {
                Next::Host => Some(Exit::HostCall),
                _ => None,
            }),
            ok => ok,
        }
    }

    fn run_frames(&mut self, entering: bool) -> Result<Exit, RtError> {
        // Entering Lua or returning from the host. Results are now on
        // the stack, including those past the caller's register window.
        if entering && !self.heap.tobefnz.is_empty() && !self.gc_stopped {
            self.start_finalizers()?;
        }
        'frames: loop {
            if let Some((a, b, total)) = self.concat_pending.take() {
                match self.concat(a, b, total)? {
                    Called::Host => return Ok(Exit::HostCall),
                    Called::Lua | Called::Done => {}
                }
            }
            if self.steps < 0 {
                self.slice_ended()?;
            }
            let Some(frame) = self.frames.last_mut() else {
                return Ok(Exit::Done);
            };
            match frame.kind {
                Kind::Boundary => return Ok(Exit::Done),
                Kind::CoBase if frame.pc == 0 => {
                    // The coroutine's function returned.
                    self.coroutine_done()?;
                    continue 'frames;
                }
                Kind::Cont { .. } | Kind::CoBase => {
                    let called = if frame.pc == 0 {
                        self.resume_cont()?
                    } else {
                        let at = std::mem::take(&mut frame.pc);
                        let nargs = self.top - at - 1;
                        self.call_or_collect(self.top, move |vm| {
                            vm.call_value(at, nargs, -1, Ret::Values)
                        })?
                    };
                    self.charge_string_work()?;
                    if matches!(called, Called::Host) {
                        return Ok(Exit::HostCall);
                    }
                    // A deferred built-in can have collected just as one
                    // called directly by the instruction loop can.
                    if !self.heap.tobefnz.is_empty() {
                        self.start_finalizers()?;
                    }
                    continue 'frames;
                }
                Kind::Lua { .. } => {}
            }
            let next = if self.hook.mask != 0 {
                self.run_top::<true>()?
            } else {
                self.run_top::<false>()?
            };
            if let Some(exit) = next {
                return Ok(exit);
            }
        }
    }

    /// Runs Lua frames from the one on top, calling and returning between
    /// Lua functions itself, until something else is on top or something
    /// needs the general machinery. `Ok(None)`: go on with the frame now on
    /// top.
    ///
    /// Two levels: a small hot loop does the common cases with everything
    /// in registers, and hands any other instruction (or a fast one whose
    /// operands need more) to `exec_slow`, which has the whole semantics.
    ///
    /// `TRACE`: a hook is set, and this is the loop's traced copy, which
    /// first asks of each instruction whether a hook is due (`hook.rs`),
    /// and leaves calls and returns to the slow path, which calls hooks.
    /// Without one the check is not there at all.
    #[inline(never)]
    ///
    /// The steps left are a local, in a register, put back in `self.steps`
    /// whenever it leaves.
    fn run_lua<const TRACE: bool>(
        &mut self,
        vec: &mut Vec<Value>,
    ) -> Result<Option<Exit>, RtError> {
        let mut steps = self.steps;
        'frame: loop {
            let Some(Frame {
                kind: Kind::Lua { closure, .. },
                base,
                pc,
                ..
            }) = self.frames.last()
            else {
                self.steps = steps;
                return Ok(None);
            };
            let (closure, mut base, mut pc) = (*closure, *base, *pc);
            if vec.len() < base + WINDOW {
                self.stack = std::mem::take(vec);
                let grown = self.ensure_stack(base + WINDOW);
                *vec = std::mem::take(&mut self.stack);
                if let Err(e) = grown {
                    self.steps = steps;
                    return self.grow_again(e, vec, base + WINDOW);
                }
            }
            // Borrowed from the closure arena, which the hot loop never
            // changes: no reference count on entry, and an upvalue is one
            // load away.
            // A call or return between Lua functions in the hot loop
            // changes these in place (and `base`, `pc`, `below`,
            // `regs`), with no trip back here.
            let cl = self.heap.closures.get(closure.idx, closure.generation);
            let mut code = &cl.proto.code[..];
            let mut consts = &cl.proto.consts[..];
            let mut upvals: &[UpvalRef] = &cl.upvals;
            // Traced: the function, for its lines, and whether a hook may
            // run in this frame.
            let proto = &*cl.proto;
            let allow = TRACE && {
                let g = self.frames.last().map(|f| f.guards).unwrap_or_default();
                g.flags & Guards::HOOK == 0 && g.finalizers == 0
            };
            let mut hook_event = crate::hook::EV_NONE;
            {
                // The stack in three parts: below the frame, its register
                // window (an array, indexed without checks), and above it.
                // Slices: their pointers and lengths are values in
                // registers, which no store into the stack can change.
                let Some((mut below, rest)) = vec.split_at_mut_checked(base) else {
                    return Err(RtError::msg("moonlet: frame outside the stack".into()));
                };
                let Some((regs, _)) = rest.split_at_mut_checked(WINDOW) else {
                    return Err(RtError::msg(
                        "moonlet: frame window outside the stack".into(),
                    ));
                };
                let Ok(mut regs) = <&mut [Value; WINDOW]>::try_from(regs) else {
                    return Err(RtError::msg(
                        "moonlet: frame window of the wrong size".into(),
                    ));
                };
                macro_rules! reg {
                    ($r:expr) => {
                        regs[$r as usize]
                    };
                }
                // A closer often uses an open upvalue of the thread
                // closing its coroutine. Both stacks are here already.
                macro_rules! slot {
                    ($op:expr, $thread:expr, $s:expr) => {{
                        let s = $s as usize;
                        if $thread != self.current {
                            let Some(slot) = self
                                .info
                                .get($thread as usize)
                                .and_then(|i| self.saved.get_mut(i.home as usize))
                                .and_then(|t| t.stack.get_mut(s))
                            else {
                                break $op;
                            };
                            slot
                        } else if s < base {
                            &mut below[s]
                        } else if s - base < WINDOW {
                            &mut regs[s - base]
                        } else {
                            break $op;
                        }
                    }};
                }
                // Steps are charged where control goes back: a backward jump
                // charges its distance (returns charge their position, in
                // `exec_slow`). The instructions a frame runs are at most its
                // last position plus its backward distances, so this bounds
                // them at no cost on straight-line code.
                // Out of steps: past the slack, the step limit; within it,
                // the end of a slice the host gave a pausable call, and the
                // driver pauses it here (the frame goes on at `$at`).
                macro_rules! charge {
                    ($n:expr) => {
                        charge!($n, pc)
                    };
                    ($n:expr, $at:expr) => {
                        steps -= $n as i64;
                        if steps < 0 {
                            if let Some(f) = self.frames.last_mut() {
                                f.pc = $at;
                            }
                            self.steps = steps;
                            if steps >= -self.slack {
                                return Ok(None);
                            }
                            return Err(RtError::steps());
                        }
                    };
                }
                // The value of upvalue `up` of the running closure.
                macro_rules! upval {
                    ($op:expr, $up:expr) => {{
                        let u = upvals[$up as usize];
                        let cell = self.heap.upvals.get(u.idx, u.generation);
                        match cell {
                            Upval::Open { thread, slot } => *slot!($op, *thread, *slot),
                            Upval::Closed(v) => *v,
                        }
                    }};
                }
                // A comparison or test decided: when the instruction after
                // it (always a jump) is to run, do the jump here, as C Lua
                // does, saving a dispatch; otherwise skip it.
                macro_rules! cond {
                    ($run_next:expr) => {
                        if $run_next {
                            if let Op::Jmp { off } = code[pc] {
                                pc = (pc as isize + 1 + off as isize) as usize;
                                if off < 0 {
                                    charge!(-off);
                                }
                            }
                        } else {
                            pc += 1;
                        }
                    };
                }
                // Try short strings and integers in the first two tables.
                // Only short strings continue in the loop. Including integers
                // there makes the compiler hash them before the array check.
                // None leaves the whole lookup to the slow path.
                macro_rules! index_fast {
                    ($tr:expr, $k:expr) => {{
                        let tables = &self.heap.tables;
                        let table = tables.get($tr.idx, $tr.generation);
                        match (table.get_hot($k, self.heap.seed), table.meta) {
                            (None, _) => None,
                            (Some(Value::Nil), Some(mt)) => {
                                // An event name is a short string: one probe.
                                let index = self.events[Event::Index as usize];
                                let h = tables
                                    .get(mt.idx, mt.generation)
                                    .get_short(index, self.heap.seed);
                                match h {
                                    Value::Nil => Some(Value::Nil),
                                    Value::Table(ht) => {
                                        let owner = tables.get(ht.idx, ht.generation);
                                        match (owner.get_hot($k, self.heap.seed), owner.meta) {
                                            (Some(Value::Nil), Some(mut mt)) => {
                                                let mut level = 1;
                                                loop {
                                                    let h = tables
                                                        .get(mt.idx, mt.generation)
                                                        .get_short(index, self.heap.seed);
                                                    let Value::Table(ht) = h else {
                                                        break if h.is_nil() {
                                                            Some(Value::Nil)
                                                        } else {
                                                            None
                                                        };
                                                    };
                                                    if level == FAST_INDEX_CHAIN {
                                                        break None;
                                                    }
                                                    let owner = tables.get(ht.idx, ht.generation);
                                                    match (
                                                        owner.get_field($k, self.heap.seed),
                                                        owner.meta,
                                                    ) {
                                                        (Some(Value::Nil), Some(m)) => {
                                                            mt = m;
                                                            level += 1;
                                                        }
                                                        (v, _) => break v,
                                                    }
                                                }
                                            }
                                            (v, _) => v,
                                        }
                                    }
                                    _ => None,
                                }
                            }
                            (Some(v), _) => Some(v),
                        }
                    }};
                }
                // `t[k] = v` with no call, or false (`Gc::store_hot`).
                macro_rules! set_fast {
                    ($tr:expr, $k:expr, $v:expr) => {{
                        let (tables, seed) = (&mut self.heap.tables, &self.heap.seed);
                        self.heap.gc.store_hot(tables, seed, $tr, $k, $v)
                    }};
                }
                // `$ints`: integers are expected, so the other arms are
                // marked cold, and LLVM lays the integer case out straight:
                // two taken jumps (to the store, back to dispatch) instead of
                // four. This loop is bound by its front end (add1: 58
                // instructions and 9 taken jumps an iteration, in about 7.5
                // cycles), so its jumps, and where they lie, decide its time.
                // Only Add asks for it: marked in every operator, the hints
                // moved registers in other handlers and cost instructions.
                macro_rules! arith {
                    ($ints:literal, $op:expr, $a:expr, $x:expr, $y:expr, |$p:ident, $q:ident| $int:expr, |$fp:ident, $fq:ident| $flt:expr) => {{
                        let v = match ($x, $y) {
                            (Value::Int($p), Value::Int($q)) => $int,
                            (Value::Float($fp), Value::Float($fq)) => {
                                if $ints {
                                    std::hint::cold_path();
                                }
                                Some(Value::Float($flt))
                            }
                            (Value::Int(p), Value::Float(q)) => {
                                if $ints {
                                    std::hint::cold_path();
                                }
                                let ($fp, $fq) = (p as f64, q);
                                Some(Value::Float($flt))
                            }
                            (Value::Float(p), Value::Int(q)) => {
                                if $ints {
                                    std::hint::cold_path();
                                }
                                let ($fp, $fq) = (p, q as f64);
                                Some(Value::Float($flt))
                            }
                            _ => {
                                if $ints {
                                    std::hint::cold_path();
                                }
                                None
                            }
                        };
                        match v {
                            Some(v) => reg!($a) = v,
                            None => break $op,
                        }
                    }};
                }
                // Bitwise, integers only (C Lua's `op_bitwise` also takes
                // floats with an integer value and numeric strings: the
                // slow path does those, and the errors).
                macro_rules! bitwise {
                    ($op:expr, $a:expr, $x:expr, $y:expr, |$p:ident, $q:ident| $int:expr) => {
                        match ($x, $y) {
                            (Value::Int($p), Value::Int($q)) => reg!($a) = Value::Int($int),
                            _ => break $op,
                        }
                    };
                }
                // A return of `$n` results from register `$a` to a caller
                // that wants them as values: pop and go on.
                macro_rules! ret {
                    ($op:expr, $a:expr, $n:expr) => {{
                        let a: usize = $a;
                        let n: usize = $n;
                        let Some(&Frame {
                            func,
                            nres,
                            ret: Ret::Values,
                            ..
                        }) = self.frames.last()
                        else {
                            break $op;
                        };
                        let want = if nres < 0 { n } else { nres as usize };
                        // The results go below this frame: anything else
                        // the slow path does. So does a return that costs
                        // more steps than are left (its position may be
                        // more than a slice): it returns in any case, then
                        // pauses at the next instruction that may, or
                        // raises the step limit's error.
                        if func + want > base || a + n > WINDOW || steps < pc as i64 {
                            break $op;
                        }
                        steps -= pc as i64;
                        self.frames.pop();
                        if n == 1 && want == 1 {
                            below[func] = regs[a];
                        } else {
                            for i in 0..want {
                                below[func + i] = if i < n { regs[a + i] } else { Value::Nil };
                            }
                        }
                        self.top = func + want;
                        // Back into a Lua caller here.
                        let Some(Frame {
                            kind: Kind::Lua { closure, .. },
                            base: cbase,
                            pc: cpc,
                            ..
                        }) = self.frames.last()
                        else {
                            continue 'frame;
                        };
                        let (closure, cbase, cpc) = (*closure, *cbase, *cpc);
                        let Some((b, rest)) = vec.split_at_mut_checked(cbase) else {
                            continue 'frame;
                        };
                        let Some(r) = rest.first_chunk_mut::<WINDOW>() else {
                            continue 'frame;
                        };
                        below = b;
                        regs = r;
                        let ccl = self.heap.closures.get(closure.idx, closure.generation);
                        code = &ccl.proto.code[..];
                        consts = &ccl.proto.consts[..];
                        upvals = &ccl.upvals;
                        base = cbase;
                        pc = cpc;
                    }};
                }
                // A library function at `func` (or the host's), called from
                // here with `nargs` arguments, `nres` results wanted, as C
                // Lua's `OP_CALL` calls one: past the slow path's second
                // look at the instruction. Then the frame on top goes on,
                // taken again from the start (the stack may have moved), as
                // after the slow path.
                macro_rules! lib_call {
                    ($n:expr, $func:expr, $nargs:expr, $nres:expr) => {{
                        if let Some(f) = self.frames.last_mut() {
                            f.pc = pc;
                        }
                        self.steps = steps;
                        // Swapped, not taken: a swap drops nothing, so
                        // there is no call of `free` in the loop to shape
                        // it (the VM's own is empty meanwhile).
                        std::mem::swap(&mut self.stack, vec);
                        let next = self.call_lib($n, $func, $nargs, $nres);
                        std::mem::swap(&mut self.stack, vec);
                        steps = self.steps;
                        match next {
                            Ok(Next::Stay) => continue 'frame,
                            Ok(Next::Switch | Next::Dispatch) => return Ok(None),
                            Ok(Next::Host) => return Ok(Some(Exit::HostCall)),
                            Err(e) => return Err(e),
                        }
                    }};
                }
                let slow = loop {
                    // Matched in place: each handler loads the operands it
                    // uses, instead of all being decoded before the dispatch.
                    let at = pc;
                    if TRACE {
                        // Not again for an instruction that runs again.
                        let stage = if self.hook.redo == self.frames.len() as u32 {
                            self.hook.redo = 0;
                            self.hook.stage
                        } else {
                            0
                        };
                        // A vararg function's `VarargPrep` is no instruction
                        // to the line and count hooks, as in C Lua: they
                        // start after it.
                        if stage < 2 && !matches!(code[at], Op::VarargPrep { .. }) {
                            hook_event = self.hook.trace(proto, at, stage, allow);
                            if hook_event != crate::hook::EV_NONE {
                                break code[at];
                            }
                        }
                    }
                    pc += 1;
                    // Only with the feature: even an empty call taking the
                    // instruction's address slows this loop down.
                    #[cfg(feature = "coverage")]
                    crate::cov::hit_op(&code[at]);
                    match code[at] {
                        Op::Move { a, b } => reg!(a) = reg!(b),
                        Op::LoadK { a, k } => reg!(a) = consts[k as usize],
                        Op::LoadInt { a, i } => reg!(a) = Value::Int(i64::from(i)),
                        Op::LoadBool { a, b } => reg!(a) = Value::Bool(b),
                        Op::GetUpval { a, up } => {
                            reg!(a) = upval!(code[at], up);
                        }
                        Op::GetTabUp { a, up, k } => {
                            let t = upval!(code[at], up);
                            // A global in a plain table.
                            let (Value::Table(tr), Value::Str(ks)) = (t, consts[k as usize]) else {
                                break code[at];
                            };
                            if ks.is_long() {
                                break code[at];
                            }
                            let table = self.heap.tables.get(tr.idx, tr.generation);
                            let v = table.get_short(ks, self.heap.seed);
                            if v.is_nil() && table.meta.is_some() {
                                break code[at];
                            }
                            reg!(a) = v;
                        }
                        Op::GetTable { a, t, key } => {
                            let Value::Table(tr) = reg!(t) else {
                                break code[at];
                            };
                            let kv = rkw(regs, consts, key);
                            let Some(v) = index_fast!(tr, kv) else {
                                break code[at];
                            };
                            reg!(a) = v;
                        }
                        Op::Method { a, obj, key } => {
                            let o = reg!(obj);
                            let Value::Table(tr) = o else { break code[at] };
                            let kv = rkw(regs, consts, key);
                            let Some(v) = index_fast!(tr, kv) else {
                                break code[at];
                            };
                            reg!(a + 1) = o;
                            reg!(a) = v;
                        }
                        Op::SetTable { t, key, v } => {
                            let Value::Table(tr) = reg!(t) else {
                                break code[at];
                            };
                            let kv = rkw(regs, consts, key);
                            let val = rkw(regs, consts, v);
                            if !set_fast!(tr, kv, val) {
                                break code[at];
                            }
                        }
                        Op::SetTabUp { up, k, v } => {
                            let t = upval!(code[at], up);
                            let Value::Table(tr) = t else { break code[at] };
                            let val = rkw(regs, consts, v);
                            if !set_fast!(tr, consts[k as usize], val) {
                                break code[at];
                            }
                        }
                        Op::SetUpval { a, up } => {
                            let v = reg!(a);
                            let u = upvals[up as usize];
                            match self.heap.upvals.get_mut(u.idx, u.generation) {
                                Upval::Open { thread, slot } => {
                                    *slot!(code[at], *thread, *slot) = v
                                }
                                // A barrier while the collector marks: the slow
                                // path does it.
                                Upval::Closed(_) if self.heap.gc.upval_store_needs_barrier(u) => {
                                    break code[at];
                                }
                                Upval::Closed(c) => *c = v,
                            }
                        }
                        Op::Add { a, b, c } => arith!(
                            true,
                            code[at],
                            a,
                            reg!(b),
                            reg!(c),
                            |p, q| Some(Value::Int(p.wrapping_add(q))),
                            |p, q| p + q
                        ),
                        Op::Sub { a, b, c } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            reg!(c),
                            |p, q| Some(Value::Int(p.wrapping_sub(q))),
                            |p, q| p - q
                        ),
                        Op::Mul { a, b, c } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            reg!(c),
                            |p, q| Some(Value::Int(p.wrapping_mul(q))),
                            |p, q| p * q
                        ),
                        Op::Div { a, b, c } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            reg!(c),
                            |p, q| Some(Value::Float(p as f64 / q as f64)),
                            |p, q| p / q
                        ),
                        // Integers only: a float `%` calls `fmod`, and a call
                        // in this loop takes registers from all of it.
                        Op::Mod { a, b, c } => match (reg!(b), reg!(c)) {
                            (Value::Int(p), Value::Int(q)) if q != 0 => {
                                reg!(a) = Value::Int(int_mod(p, q));
                            }
                            _ => break code[at],
                        },
                        Op::IDiv { a, b, c } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            reg!(c),
                            |p, q| (q != 0).then(|| Value::Int(int_floor_div(p, q))),
                            |p, q| float_floor_div(p, q)
                        ),
                        Op::AddK { a, b, k } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            consts[k as usize],
                            |p, q| Some(Value::Int(p.wrapping_add(q))),
                            |p, q| p + q
                        ),
                        Op::SubK { a, b, k } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            consts[k as usize],
                            |p, q| Some(Value::Int(p.wrapping_sub(q))),
                            |p, q| p - q
                        ),
                        Op::AddI { a, b, i } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            Value::Int(i64::from(i)),
                            |p, q| Some(Value::Int(p.wrapping_add(q))),
                            |p, q| p + q
                        ),
                        Op::SubI { a, b, i } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            Value::Int(i64::from(i)),
                            |p, q| Some(Value::Int(p.wrapping_sub(q))),
                            |p, q| p - q
                        ),
                        Op::MulK { a, b, k } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            consts[k as usize],
                            |p, q| Some(Value::Int(p.wrapping_mul(q))),
                            |p, q| p * q
                        ),
                        Op::DivK { a, b, k } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            consts[k as usize],
                            |p, q| Some(Value::Float(p as f64 / q as f64)),
                            |p, q| p / q
                        ),
                        Op::ModK { a, b, k } => match (reg!(b), consts[k as usize]) {
                            (Value::Int(p), Value::Int(q)) if q != 0 => {
                                reg!(a) = Value::Int(int_mod(p, q));
                            }
                            _ => break code[at],
                        },
                        Op::IDivK { a, b, k } => arith!(
                            false,
                            code[at],
                            a,
                            reg!(b),
                            consts[k as usize],
                            |p, q| (q != 0).then(|| Value::Int(int_floor_div(p, q))),
                            |p, q| float_floor_div(p, q)
                        ),
                        Op::BAnd { a, b, c } => {
                            bitwise!(code[at], a, reg!(b), reg!(c), |p, q| p & q)
                        }
                        Op::BOr { a, b, c } => {
                            bitwise!(code[at], a, reg!(b), reg!(c), |p, q| p | q)
                        }
                        Op::BXor { a, b, c } => {
                            bitwise!(code[at], a, reg!(b), reg!(c), |p, q| p ^ q)
                        }
                        Op::Shl { a, b, c } => {
                            bitwise!(code[at], a, reg!(b), reg!(c), |p, q| shift_left(p, q))
                        }
                        Op::Shr { a, b, c } => bitwise!(code[at], a, reg!(b), reg!(c), |p, q| {
                            shift_left(p, q.wrapping_neg())
                        }),
                        Op::BAndK { a, b, k } => {
                            bitwise!(code[at], a, reg!(b), consts[k as usize], |p, q| p & q)
                        }
                        Op::BOrK { a, b, k } => {
                            bitwise!(code[at], a, reg!(b), consts[k as usize], |p, q| p | q)
                        }
                        Op::BXorK { a, b, k } => {
                            bitwise!(code[at], a, reg!(b), consts[k as usize], |p, q| p ^ q)
                        }
                        Op::ShlK { a, b, k } => {
                            bitwise!(code[at], a, reg!(b), consts[k as usize], |p, q| shift_left(
                                p, q
                            ))
                        }
                        Op::ShrK { a, b, k } => {
                            bitwise!(code[at], a, reg!(b), consts[k as usize], |p, q| {
                                shift_left(p, q.wrapping_neg())
                            })
                        }
                        Op::Unary {
                            op: UnaryOp::Not,
                            a,
                            b,
                        } => reg!(a) = Value::Bool(!reg!(b).truthy()),
                        Op::Unary {
                            op: UnaryOp::BNot,
                            a,
                            b,
                        } => match reg!(b) {
                            Value::Int(p) => reg!(a) = Value::Int(!p),
                            _ => break code[at],
                        },
                        // A string's length; a table's border when no
                        // metatable may say otherwise and the hash part
                        // need not be asked (`Table::len_hot`).
                        Op::Unary {
                            op: UnaryOp::Len,
                            a,
                            b,
                        } => match reg!(b) {
                            Value::Str(s) => reg!(a) = Value::Int(self.heap.str(s).len() as i64),
                            Value::Table(t) => {
                                let table = self.heap.tables.get(t.idx, t.generation);
                                match (table.meta, table.len_hot()) {
                                    (None, Some(n)) => reg!(a) = Value::Int(n),
                                    _ => break code[at],
                                }
                            }
                            _ => break code[at],
                        },
                        Op::Unary {
                            op: UnaryOp::Neg,
                            a,
                            b,
                        } => match reg!(b) {
                            Value::Int(i) => reg!(a) = Value::Int(i.wrapping_neg()),
                            Value::Float(f) => reg!(a) = Value::Float(-f),
                            _ => break code[at],
                        },
                        Op::Jmp { off } => {
                            pc = (pc as isize + off as isize) as usize;
                            if off < 0 {
                                charge!(-off);
                            }
                        }
                        Op::Eq { a, b, k } => {
                            let eq = match (rkw(regs, consts, a), rkw(regs, consts, b)) {
                                (Value::Int(p), Value::Int(q)) => p == q,
                                (Value::Str(p), Value::Str(q)) if !(p.is_long() && q.is_long()) => {
                                    p == q
                                }
                                (Value::Nil, Value::Nil) => true,
                                (Value::Bool(p), Value::Bool(q)) => p == q,
                                (Value::Nil, Value::Bool(_) | Value::Int(_) | Value::Str(_)) => {
                                    false
                                }
                                _ => break code[at],
                            };
                            cond!(eq == k);
                        }
                        Op::Lt { a, b, k } => {
                            let r = match (rkw(regs, consts, a), rkw(regs, consts, b)) {
                                (Value::Int(p), Value::Int(q)) => p < q,
                                (Value::Float(p), Value::Float(q)) => p < q,
                                _ => break code[at],
                            };
                            cond!(r == k);
                        }
                        Op::Le { a, b, k } => {
                            let r = match (rkw(regs, consts, a), rkw(regs, consts, b)) {
                                (Value::Int(p), Value::Int(q)) => p <= q,
                                (Value::Float(p), Value::Float(q)) => p <= q,
                                _ => break code[at],
                            };
                            cond!(r == k);
                        }
                        // Against an integer in the instruction (exact as a
                        // float: it fits in 32 bits). A number equals no
                        // other type, with no metamethod.
                        Op::EqI { a, i, k } => {
                            let eq = match reg!(a) {
                                Value::Int(p) => p == i64::from(i),
                                Value::Float(p) => p == f64::from(i),
                                _ => false,
                            };
                            cond!(eq == k);
                        }
                        Op::LtI { a, i, k } => {
                            let r = match reg!(a) {
                                Value::Int(p) => p < i64::from(i),
                                Value::Float(p) => p < f64::from(i),
                                _ => break code[at],
                            };
                            cond!(r == k);
                        }
                        Op::LeI { a, i, k } => {
                            let r = match reg!(a) {
                                Value::Int(p) => p <= i64::from(i),
                                Value::Float(p) => p <= f64::from(i),
                                _ => break code[at],
                            };
                            cond!(r == k);
                        }
                        Op::GtI { a, i, k } => {
                            let r = match reg!(a) {
                                Value::Int(p) => p > i64::from(i),
                                Value::Float(p) => p > f64::from(i),
                                _ => break code[at],
                            };
                            cond!(r == k);
                        }
                        Op::GeI { a, i, k } => {
                            let r = match reg!(a) {
                                Value::Int(p) => p >= i64::from(i),
                                Value::Float(p) => p >= f64::from(i),
                                _ => break code[at],
                            };
                            cond!(r == k);
                        }
                        Op::Test { a, k } => {
                            cond!(reg!(a).truthy() == k);
                        }
                        Op::TestSet { a, b, k } => {
                            let v = reg!(b);
                            let jump = v.truthy() == k;
                            if jump {
                                reg!(a) = v;
                            }
                            cond!(jump);
                        }
                        Op::ForLoop { a, off } => {
                            let a = a as usize;
                            match (regs[a + 1], regs[a], regs[a + 2]) {
                                // The count first: the loop ends when it is 0.
                                (Value::Int(count), Value::Int(i), Value::Int(step)) => {
                                    if count > 0 {
                                        let next = i.wrapping_add(step);
                                        // The index and the count change their
                                        // numbers only, their tags as read (C
                                        // Lua's `chgivalue`).
                                        if let Value::Int(x) = &mut regs[a] {
                                            *x = next;
                                        }
                                        if let Value::Int(x) = &mut regs[a + 1] {
                                            *x = count - 1;
                                        }
                                        regs[a + 3] = Value::Int(next);
                                        pc -= off as usize;
                                        charge!(off);
                                    }
                                }
                                (Value::Float(limit), Value::Float(i), Value::Float(step)) => {
                                    let next = i + step;
                                    if if step > 0.0 {
                                        next <= limit
                                    } else {
                                        limit <= next
                                    } {
                                        regs[a] = Value::Float(next);
                                        regs[a + 3] = Value::Float(next);
                                        pc -= off as usize;
                                        charge!(off);
                                    }
                                }
                                _ => {}
                            }
                        }
                        Op::TForLoop { a, off } => {
                            let a = a as usize;
                            let v = regs[a + 4];
                            if !v.is_nil() {
                                regs[a + 2] = v;
                                pc -= off as usize;
                                charge!(off);
                            }
                        }
                        Op::Call { a, b, c } => {
                            // Lua to Lua, room on the stack and in the frame
                            // list: push the frame and go on.
                            if TRACE {
                                break code[at];
                            }
                            let callee = match reg!(a) {
                                Value::Closure(callee) => callee,
                                // A library function, its arguments counted.
                                Value::Native(n) if b != 0 => lib_call!(
                                    n,
                                    base + a as usize,
                                    b as usize - 1,
                                    i32::from(c) - 1
                                ),
                                _ => break code[at],
                            };
                            let func = base + a as usize;
                            // With `b == 0` the arguments run up to the top
                            // (`f(...)`, `f(g())`).
                            let nargs = if b == 0 {
                                match self.top.checked_sub(func + 1) {
                                    Some(n) => n,
                                    None => break code[at],
                                }
                            } else {
                                b as usize - 1
                            };
                            let callee_cl = self.heap.closures.get(callee.idx, callee.generation);
                            let callee_proto = &callee_cl.proto;
                            let nparams = callee_proto.nparams as usize;
                            let max_stack = callee_proto.max_stack as usize;
                            // (Whether its window fits in the stack, entering
                            // it below finds out.)
                            let first = a as usize + 1;
                            if max_stack + EXTRA > WINDOW || self.frames.len() >= MAX_FRAMES {
                                break code[at];
                            }
                            // Missing arguments are nil.
                            let Some(missing) =
                                regs.get_mut(first + nargs..first + nparams.max(nargs))
                            else {
                                break code[at];
                            };
                            for v in missing {
                                *v = Value::Nil;
                            }
                            let new_base = func + 1;
                            // A call costs a step: calls that never return
                            // (until the stack overflows) are not free. A
                            // pause here makes the call again when it goes on.
                            charge!(1, pc - 1);
                            // Room checked right at the push, so it needs no code
                            // to grow; the caller's position after.
                            let frames = &mut self.frames;
                            let n = frames.len();
                            let Some(guards) = frames.last().map(|f| f.guards) else {
                                break code[at];
                            };
                            if n == frames.capacity() {
                                break code[at];
                            }
                            frames.push(Frame {
                                func,
                                base: new_base,
                                pc: 0,
                                nres: i32::from(c) - 1,
                                guards,
                                ret: Ret::Values,
                                // The count of arguments, for a vararg
                                // callee's `VarargPrep`.
                                kind: Kind::Lua {
                                    closure: callee,
                                    nvarargs: nargs as u32,
                                    tail: false,
                                },
                            });
                            if let Some(caller) = frames.get_mut(n - 1) {
                                caller.pc = pc;
                            }
                            // Into the callee here, with what was looked up
                            // (its window fits: checked above).
                            let Some((b, rest)) = vec.split_at_mut_checked(new_base) else {
                                continue 'frame;
                            };
                            let Some(r) = rest.first_chunk_mut::<WINDOW>() else {
                                continue 'frame;
                            };
                            below = b;
                            regs = r;
                            code = &callee_proto.code[..];
                            consts = &callee_proto.consts[..];
                            upvals = &callee_cl.upvals;
                            base = new_base;
                            pc = 0;
                        }
                        // A generic `for`'s call of its iterator (C Lua's
                        // TFORCALL): the function and its two values copied
                        // above them, then a call with two arguments; one of
                        // the library's (`next`, `ipairs`'s) from here.
                        Op::TForCall { a, c } => {
                            if TRACE {
                                break code[at];
                            }
                            let a = a as usize;
                            let Value::Native(n) = reg!(a) else {
                                break code[at];
                            };
                            reg!(a + 4) = reg!(a);
                            reg!(a + 5) = reg!(a + 1);
                            reg!(a + 6) = reg!(a + 2);
                            lib_call!(n, base + a + 4, 2, i32::from(c))
                        }
                        Op::TailCall { a, b } => {
                            // Lua to Lua: the callee and its arguments move
                            // down to this frame's function slot and the frame
                            // becomes the callee's, when nothing else is to do
                            // (no upvalues to close, a window that fits).
                            if TRACE {
                                break code[at];
                            }
                            let Value::Closure(callee) = reg!(a) else {
                                break code[at];
                            };
                            let a = a as usize;
                            // With `b == 0` the arguments run up to the top:
                            // here as many as cost no step (the slow path
                            // charges for more).
                            let nargs = if b == 0 {
                                match self.top.checked_sub(base + a + 1) {
                                    Some(n) if n <= VALUES_PER_STEP => n,
                                    _ => break code[at],
                                }
                            } else {
                                b as usize - 1
                            };
                            let callee_cl = self.heap.closures.get(callee.idx, callee.generation);
                            let callee_proto = &callee_cl.proto;
                            let nparams = callee_proto.nparams as usize;
                            let Some(frame) = self.frames.last_mut() else {
                                break code[at];
                            };
                            let dst = frame.func;
                            if callee_proto.max_stack as usize + EXTRA > WINDOW
                                || a + 1 + nargs.max(nparams) > WINDOW
                                || dst >= base
                                || self
                                    .open_upvals
                                    .last()
                                    .is_some_and(|&(slot, _)| slot >= base)
                                || steps - (pc as i64) < -self.slack
                            {
                                break code[at];
                            }
                            steps -= pc as i64;
                            // Downward, in order: each slot is read before it
                            // is written over. It lies below the window or in
                            // it; when the frame's function is right below it
                            // (no varargs), the function below and the rest
                            // in it, with no question per value.
                            let n = nargs.max(nparams);
                            if dst + 1 == base {
                                below[dst] = regs[a];
                                for i in 0..n {
                                    regs[i] = if i < nargs {
                                        regs[a + 1 + i]
                                    } else {
                                        Value::Nil
                                    };
                                }
                            } else {
                                for i in 0..=n {
                                    let v = if i <= nargs { regs[a + i] } else { Value::Nil };
                                    let s = dst + i;
                                    if s < base {
                                        below[s] = v;
                                    } else {
                                        regs[s - base] = v;
                                    }
                                }
                            }
                            let new_base = dst + 1;
                            frame.base = new_base;
                            frame.pc = 0;
                            frame.kind = Kind::Lua {
                                closure: callee,
                                nvarargs: nargs as u32,
                                tail: true,
                            };
                            // Pause at the callee's first instruction so the
                            // call is neither repeated nor charged twice.
                            if steps < 0 {
                                self.steps = steps;
                                return Ok(None);
                            }
                            // Into the callee here, as a call goes (its window
                            // fits: checked).
                            let Some((b, rest)) = vec.split_at_mut_checked(new_base) else {
                                continue 'frame;
                            };
                            let Some(r) = rest.first_chunk_mut::<WINDOW>() else {
                                continue 'frame;
                            };
                            below = b;
                            regs = r;
                            code = &callee_proto.code[..];
                            consts = &callee_proto.consts[..];
                            upvals = &callee_cl.upvals;
                            base = new_base;
                            pc = 0;
                        }
                        Op::Return { a, b, close } => {
                            // Results to a caller that wants them as values,
                            // with nothing to close (the compiler knows):
                            // pop and go on. With `b == 0` they run up to the
                            // top (`return f()`, `return ...`).
                            if TRACE || close {
                                break code[at];
                            }
                            let n = if b == 0 {
                                match self.top.checked_sub(base + a as usize) {
                                    Some(n) => n,
                                    None => break code[at],
                                }
                            } else {
                                b as usize - 1
                            };
                            ret!(code[at], a as usize, n);
                        }
                        // A vararg function starts: its fixed parameters
                        // move above the varargs, and the frame's base
                        // with them (C Lua's VARARGPREP). Up to four, as
                        // one block of four (the rest is its own registers,
                        // written before they are read), which takes no
                        // call of `memmove` in this loop. A hook's call
                        // event comes after it: the slow path.
                        Op::VarargPrep { n } => {
                            if TRACE {
                                break code[at];
                            }
                            let Some(frame) = self.frames.last_mut() else {
                                break code[at];
                            };
                            let Kind::Lua { nvarargs, .. } = &mut frame.kind else {
                                break code[at];
                            };
                            let (nargs, nparams) = (*nvarargs as usize, n as usize);
                            if nargs <= nparams {
                                *nvarargs = 0;
                            } else {
                                if nparams > 4 || nargs + 4 > WINDOW {
                                    break code[at];
                                }
                                *nvarargs = (nargs - nparams) as u32;
                                if nparams != 0 {
                                    let four = [regs[0], regs[1], regs[2], regs[3]];
                                    regs[nargs..nargs + 4].copy_from_slice(&four);
                                }
                                let new_base = base + nargs;
                                frame.base = new_base;
                                frame.pc = pc;
                                let Some((b, rest)) = vec.split_at_mut_checked(new_base) else {
                                    continue 'frame;
                                };
                                let Some(r) = rest.first_chunk_mut::<WINDOW>() else {
                                    continue 'frame;
                                };
                                below = b;
                                regs = r;
                                base = new_base;
                            }
                        }
                        // `...`: the varargs lie right below the frame's
                        // base. All of them (`n == 0`, as many as fit the
                        // window with its room above, and few enough to
                        // cost no step), or `n - 1`, nils past the last.
                        // One loop for both, which takes no call of
                        // `memcpy` in this loop.
                        Op::Vararg { a, n } => {
                            let Some(&Frame {
                                kind: Kind::Lua { nvarargs, .. },
                                ..
                            }) = self.frames.last()
                            else {
                                break code[at];
                            };
                            let (a, nv) = (a as usize, nvarargs as usize);
                            let Some(from) = below.len().checked_sub(nv) else {
                                break code[at];
                            };
                            let want = if n == 0 {
                                if nv > VALUES_PER_STEP || a + nv + EXTRA > WINDOW {
                                    break code[at];
                                }
                                self.top = base + a + nv;
                                nv
                            } else {
                                n as usize - 1
                            };
                            let Some(to) = regs.get_mut(a..a + want) else {
                                break code[at];
                            };
                            for (i, v) in to.iter_mut().enumerate() {
                                *v = if i < nv { below[from + i] } else { Value::Nil };
                            }
                        }
                        // One result, or none (C Lua's RETURN1, RETURN0).
                        Op::Return1 { a } => {
                            if TRACE {
                                break code[at];
                            }
                            ret!(code[at], a as usize, 1);
                        }
                        Op::Return0 => {
                            if TRACE {
                                break code[at];
                            }
                            ret!(code[at], 0, 0);
                        }
                        // Every other instruction, named so the dispatch needs no range
                        // check: the slow path does them.
                        Op::LoadNil { .. }
                        | Op::NewTable { .. }
                        | Op::Arith { .. }
                        | Op::ArithK { .. }
                        | Op::Concat { .. }
                        | Op::ForPrep { .. }
                        | Op::TForPrep { .. }
                        | Op::SetList { .. }
                        | Op::Closure { .. }
                        | Op::Close { .. }
                        | Op::Tbc { .. } => break code[at],
                    }
                };
                if TRACE && hook_event != crate::hook::EV_NONE {
                    // The hook runs before the instruction, the frame at it
                    // (its position past it, as C Lua's).
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = pc + 1;
                    }
                    self.steps = steps;
                    self.stack = std::mem::take(vec);
                    let r = self.trace_hook(hook_event);
                    *vec = std::mem::take(&mut self.stack);
                    steps = self.steps;
                    match r? {
                        Called::Host => return Ok(Some(Exit::HostCall)),
                        _ => continue 'frame,
                    }
                }
                // The slow path, with the state whole again; out of line, so
                // what it does leaves the loop above as it is laid out.
                let fi = self.frames.len() - 1;
                self.frames[fi].pc = pc;
                self.steps = steps;
                self.stack = std::mem::take(vec);
                let next = self
                    .slow_step(slow, base, fi, pc)
                    .and_then(|next| self.charge_string_work().map(|()| next));
                *vec = std::mem::take(&mut self.stack);
                steps = self.steps;
                match next? {
                    // The frame's pc says where it goes on; in the other
                    // copy of this loop if a hook was set or taken away.
                    Next::Stay | Next::Switch => {
                        if TRACE != (self.hook.mask != 0) {
                            return Ok(None);
                        }
                        continue 'frame;
                    }
                    Next::Host => return Ok(Some(Exit::HostCall)),
                    Next::Dispatch => return Ok(None),
                }
            }
        }
    }

    /// No room for the registers of the frame `run_lua` was to go on with:
    /// once more after a collection, and it starts on that frame again. The
    /// call is made, or has returned; there is no instruction to run again.
    #[cold]
    #[inline(never)]
    fn grow_again(
        &mut self,
        e: RtError,
        vec: &mut Vec<Value>,
        needed: usize,
    ) -> Result<Option<Exit>, RtError> {
        self.stack = std::mem::take(vec);
        let grown = self.second_try(e, None, move |vm| vm.ensure_stack(needed));
        *vec = std::mem::take(&mut self.stack);
        grown.map(|()| None)
    }

    /// A library function (or the host's) at `func`, called by the hot
    /// loop (`lib_call!`, never in its traced copy) with `nargs` arguments,
    /// `nres` results wanted: what `slow_step` does for it, and what the
    /// loop is to do next. `Next::Stay`: go on with the frame now on top;
    /// `Next::Switch`: leave for the loop's other copy, a hook being set;
    /// `Next::Host`: the host is to call.
    #[inline(never)]
    fn call_lib(
        &mut self,
        n: NativeRef,
        func: usize,
        nargs: usize,
        nres: i32,
    ) -> Result<Next, RtError> {
        let called = match self.heap.native(n).kind {
            NativeKind::Builtin(f) if self.hook.mask & crate::hook::MASK_CALL == 0 => {
                self.builtin_body(f, n, func, nargs, nres, Ret::Values, true)?
            }
            _ => self.call_value(func, nargs, nres, Ret::Values)?,
        };
        let next = Next::after(called);
        if next != Next::Host && !self.heap.tobefnz.is_empty() {
            self.start_finalizers()?;
        }
        self.charge_string_work()?;
        Ok(match next {
            Next::Host => Next::Host,
            _ if self.hook.mask != 0 => Next::Switch,
            _ => Next::Stay,
        })
    }

    /// The arguments of a call at `func` that run up to the top, and one.
    #[cold]
    #[inline(never)]
    fn to_top(&self, func: usize) -> usize {
        self.top - func
    }

    /// An instruction the hot loop leaves, with the state whole: a library
    /// function called by a call instruction, the commonest case, straight
    /// (past the general dispatch of `exec_slow` and `call_value`); the
    /// rest by `exec_slow`. Then, between two instructions, the finalizers
    /// the collector found start, as calls on top.
    #[inline(never)]
    fn slow_step(&mut self, slow: Op, base: usize, fi: usize, pc: usize) -> Result<Next, RtError> {
        // `return f(x)` too: as `exec_slow` does, it charges its position
        // and is a plain call, and the `return` after it takes the results.
        // And a generic `for`'s call of its iterator (C Lua's TFORCALL): the
        // function and its two values copied above them, then a call with
        // two arguments (`exec_slow` copies them again, for any other).
        // `b`: the arguments and one, as in the instruction, but counted up
        // to the top for its 0 (`f(...)`, `f(g())`; out of line, so the
        // common call pays a branch for it, not the count); 0 for no call.
        let (a, b, nres, tail) = match slow {
            Op::Call { a, b, c } => (
                a as usize,
                if b == 0 {
                    self.to_top(base + a as usize)
                } else {
                    b as usize
                },
                i32::from(c) - 1,
                false,
            ),
            Op::TailCall { a, b } => (
                a as usize,
                if b == 0 {
                    self.to_top(base + a as usize)
                } else {
                    b as usize
                },
                -1,
                true,
            ),
            Op::TForCall { a, c } => {
                match self.stack.get_mut(base + a as usize..base + a as usize + 7) {
                    Some(w) => {
                        w.copy_within(0..3, 4);
                        (a as usize + 4, 3, i32::from(c), false)
                    }
                    // (Never: the frame's registers hold them.) The general way.
                    None => (0, 0, 0, false),
                }
            }
            _ => (0, 0, 0, false),
        };
        let builtin = match self.stack.get(base + a) {
            Some(Value::Native(n)) if b != 0 => match self.heap.native(*n).kind {
                NativeKind::Builtin(f) => Some((f, *n)),
                NativeKind::Host(_) => None,
            },
            _ => None,
        };
        let next = match (builtin, slow) {
            // A table constructor and a concatenation, the next commonest,
            // as `exec_slow` does them.
            (_, Op::NewTable { a, arr, hash }) => {
                let t = self.new_table_gc(arr as usize, hash as usize, base + a as usize)?;
                self.stack[base + a as usize] = Value::Table(t);
                Next::Stay
            }
            (_, Op::Concat { a, b, n }) => {
                self.check_gc_at(base + b as usize + n as usize);
                Next::after(self.concat(base + a as usize, base + b as usize, n as usize)?)
            }
            (Some((f, n)), _) => {
                if tail {
                    self.charge_steps(pc)?;
                }
                let func = base + a;
                let nargs = b - 1;
                Next::after(if self.hook.mask & crate::hook::MASK_CALL != 0 {
                    self.call_builtin(f, n, func, nargs, nres, Ret::Values, true)?
                } else {
                    self.builtin_body(f, n, func, nargs, nres, Ret::Values, true)?
                })
            }
            (None, _) => {
                let Kind::Lua { closure, .. } = self.frames[fi].kind else {
                    return Err(RtError::msg("moonlet: no Lua frame".into()));
                };
                self.exec_slow(slow, closure, base, fi)?
            }
        };
        if next != Next::Host && !self.heap.tobefnz.is_empty() {
            self.start_finalizers()?;
        }
        Ok(next)
    }

    /// One instruction with its whole semantics: the ones the hot loop
    /// leaves, and the fast ones whose operands need a metamethod, a
    /// conversion or an error. The frame's `pc` is past the instruction.
    #[inline(never)]
    fn exec_slow(
        &mut self,
        op: Op,
        closure: ClosureRef,
        base: usize,
        fi: usize,
    ) -> Result<Next, RtError> {
        crate::cov::hit_str("slow");
        crate::cov::hit_op(&op);
        let proto = self.heap.closure(closure).proto.clone();
        let proto = &*proto;
        let consts = &proto.consts[..];
        let stay = |c: Option<Called>| match c {
            None => Next::Stay,
            Some(Called::Host) => Next::Host,
            Some(_) => Next::Switch,
        };
        let called = |c: Called| match c {
            Called::Done => Next::Stay,
            Called::Host => Next::Host,
            Called::Lua => Next::Switch,
        };
        let upval = |vm: &Vm, up: u8| vm.heap.closure(closure).upvals[up as usize];
        let get_upval = |vm: &Vm, up: u8| vm.upval_value(upval(vm, up));
        let pc = self.frames[fi].pc;
        Ok(match op {
            Op::Move { a, b } => {
                self.stack[base + a as usize] = self.stack[base + b as usize];
                Next::Stay
            }
            Op::LoadK { a, k } => {
                self.stack[base + a as usize] = consts[k as usize];
                Next::Stay
            }
            Op::LoadInt { a, i } => {
                self.stack[base + a as usize] = Value::Int(i64::from(i));
                Next::Stay
            }
            Op::LoadBool { a, b } => {
                self.stack[base + a as usize] = Value::Bool(b);
                Next::Stay
            }
            Op::LoadNil { a, n } => {
                let a = base + a as usize;
                for v in &mut self.stack[a..=a + n as usize] {
                    *v = Value::Nil;
                }
                Next::Stay
            }
            Op::GetUpval { a, up } => {
                self.stack[base + a as usize] = get_upval(self, up);
                Next::Stay
            }
            Op::SetUpval { a, up } => {
                let v = self.stack[base + a as usize];
                let u = upval(self, up);
                self.set_upval_value(u, v);
                Next::Stay
            }
            Op::GetTabUp { a, up, k } => {
                let t = get_upval(self, up);
                stay(self.index_into(t, consts[k as usize], base + a as usize)?)
            }
            Op::SetTabUp { up, k, v } => {
                let t = get_upval(self, up);
                let val = rk(&self.stack, base, consts, v);
                stay(self.newindex(t, consts[k as usize], val)?)
            }
            Op::GetTable { a, t, key } => {
                let tv = self.stack[base + t as usize];
                let kv = rk(&self.stack, base, consts, key);
                stay(self.index_into(tv, kv, base + a as usize)?)
            }
            Op::SetTable { t, key, v } => {
                let tv = self.stack[base + t as usize];
                let kv = rk(&self.stack, base, consts, key);
                let val = rk(&self.stack, base, consts, v);
                stay(self.newindex(tv, kv, val)?)
            }
            Op::NewTable { a, arr, hash } => {
                let t = self.new_table_gc(arr as usize, hash as usize, base + a as usize)?;
                self.stack[base + a as usize] = Value::Table(t);
                Next::Stay
            }
            Op::Method { a, obj, key } => {
                let o = self.stack[base + obj as usize];
                let kv = rk(&self.stack, base, consts, key);
                let a = base + a as usize;
                self.stack[a + 1] = o;
                stay(self.index_into(o, kv, a)?)
            }
            Op::Add { a, b, c } => self.arith_op(
                ArithOp::Add,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::Sub { a, b, c } => self.arith_op(
                ArithOp::Sub,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::Mul { a, b, c } => self.arith_op(
                ArithOp::Mul,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::Div { a, b, c } => self.arith_op(
                ArithOp::Div,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::Mod { a, b, c } => self.arith_op(
                ArithOp::Mod,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::IDiv { a, b, c } => self.arith_op(
                ArithOp::IDiv,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::Arith { op, a, b, c } => self.arith_op(
                op,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::AddK { a, b, k } => self.arith_op(
                ArithOp::Add,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::SubK { a, b, k } => self.arith_op(
                ArithOp::Sub,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::AddI { a, b, i } => self.arith_op(
                ArithOp::Add,
                base,
                a,
                self.stack[base + b as usize],
                Value::Int(i64::from(i)),
            )?,
            Op::SubI { a, b, i } => self.arith_op(
                ArithOp::Sub,
                base,
                a,
                self.stack[base + b as usize],
                Value::Int(i64::from(i)),
            )?,
            Op::MulK { a, b, k } => self.arith_op(
                ArithOp::Mul,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::DivK { a, b, k } => self.arith_op(
                ArithOp::Div,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::ModK { a, b, k } => self.arith_op(
                ArithOp::Mod,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::IDivK { a, b, k } => self.arith_op(
                ArithOp::IDiv,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::BAnd { a, b, c } => self.arith_op(
                ArithOp::BAnd,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::BAndK { a, b, k } => self.arith_op(
                ArithOp::BAnd,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::BOr { a, b, c } => self.arith_op(
                ArithOp::BOr,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::BOrK { a, b, k } => self.arith_op(
                ArithOp::BOr,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::BXor { a, b, c } => self.arith_op(
                ArithOp::BXor,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::BXorK { a, b, k } => self.arith_op(
                ArithOp::BXor,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::Shl { a, b, c } => self.arith_op(
                ArithOp::Shl,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::ShlK { a, b, k } => self.arith_op(
                ArithOp::Shl,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::Shr { a, b, c } => self.arith_op(
                ArithOp::Shr,
                base,
                a,
                self.stack[base + b as usize],
                self.stack[base + c as usize],
            )?,
            Op::ShrK { a, b, k } => self.arith_op(
                ArithOp::Shr,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::ArithK { op, a, b, k } => self.arith_op(
                op,
                base,
                a,
                self.stack[base + b as usize],
                consts[k as usize],
            )?,
            Op::Unary { op, a, b } => {
                let x = self.stack[base + b as usize];
                stay(self.unary(op, x, base + a as usize)?)
            }
            Op::Concat { a, b, n } => {
                self.check_gc_at(base + b as usize + n as usize);
                called(self.concat(base + a as usize, base + b as usize, n as usize)?)
            }
            Op::Jmp { off } => {
                self.frames[fi].pc = (pc as isize + off as isize) as usize;
                Next::Stay
            }
            Op::Eq { a, b, k } => {
                let x = rk(&self.stack, base, consts, a);
                let y = rk(&self.stack, base, consts, b);
                match self.equals(x, y)? {
                    Ok(eq) => {
                        if eq != k {
                            self.frames[fi].pc += 1;
                        }
                        Next::Stay
                    }
                    Err(c) => called(c),
                }
            }
            Op::EqI { a, i, k } => {
                // Never a metamethod: the hot loop does it, unless traced.
                let eq = match self.stack[base + a as usize] {
                    Value::Int(p) => p == i64::from(i),
                    Value::Float(p) => p == f64::from(i),
                    _ => false,
                };
                if eq != k {
                    self.frames[fi].pc += 1;
                }
                Next::Stay
            }
            Op::Lt { .. }
            | Op::Le { .. }
            | Op::LtI { .. }
            | Op::LeI { .. }
            | Op::GtI { .. }
            | Op::GeI { .. } => {
                // The operands as written, an immediate as an integer.
                let r = |a: u8| self.stack[base + a as usize];
                let (x, y, le, k) = match op {
                    Op::Lt { a, b, k } | Op::Le { a, b, k } => (
                        rk(&self.stack, base, consts, a),
                        rk(&self.stack, base, consts, b),
                        matches!(op, Op::Le { .. }),
                        k,
                    ),
                    Op::LtI { a, i, k } => (r(a), Value::Int(i64::from(i)), false, k),
                    Op::LeI { a, i, k } => (r(a), Value::Int(i64::from(i)), true, k),
                    Op::GtI { a, i, k } => (Value::Int(i64::from(i)), r(a), false, k),
                    Op::GeI { a, i, k } => (Value::Int(i64::from(i)), r(a), true, k),
                    _ => return Ok(Next::Stay),
                };
                match self.less(x, y, le, k)? {
                    Ok(r) => {
                        if r != k {
                            self.frames[fi].pc += 1;
                        }
                        Next::Stay
                    }
                    Err(c) => called(c),
                }
            }
            Op::Test { a, k } => {
                if self.stack[base + a as usize].truthy() != k {
                    self.frames[fi].pc += 1;
                }
                Next::Stay
            }
            Op::TestSet { a, b, k } => {
                let v = self.stack[base + b as usize];
                if v.truthy() == k {
                    self.stack[base + a as usize] = v;
                } else {
                    self.frames[fi].pc += 1;
                }
                Next::Stay
            }
            Op::Call { a, b, c } => {
                let func = base + a as usize;
                let nargs = if b == 0 {
                    self.top - func - 1
                } else {
                    b as usize - 1
                };
                if let Value::Closure(callee) = self.stack[func] {
                    let c =
                        self.push_lua(callee, func, nargs, i32::from(c) - 1, Ret::Values, false)?;
                    return Ok(if let Called::Host = c {
                        Next::Host
                    } else {
                        Next::Switch
                    });
                }
                called(self.call_value(func, nargs, i32::from(c) - 1, Ret::Values)?)
            }
            Op::TailCall { a, b } => {
                self.charge_steps(pc)?;
                let func = base + a as usize;
                let nargs = if b == 0 {
                    self.top - func - 1
                } else {
                    b as usize - 1
                };
                // A Lua __call takes the frame too. Resolve the chain
                // before deciding whether a return instruction is needed.
                let indirect = !self.stack[func].is_function();
                let nargs = if indirect {
                    self.resolve_call(func, nargs)?
                } else {
                    nargs
                };
                if let Value::Closure(callee) = self.stack[func] {
                    self.charge_values(nargs)?;
                    return Ok(match self.tail_call(callee, func, nargs, base, fi)? {
                        Called::Host => Next::Host,
                        _ if self.steps < 0 => Next::Dispatch,
                        _ => Next::Switch,
                    });
                }
                // A native returns through the following Return. After
                // shifting arguments retry only the resolved call.
                if indirect {
                    return self
                        .call_or_collect(func + nargs + 1, move |vm| {
                            vm.call_value(func, nargs, -1, Ret::Values)
                        })
                        .map(called);
                }
                called(self.call_value(func, nargs, -1, Ret::Values)?)
            }
            Op::Return { .. } | Op::Return1 { .. } | Op::Return0 => {
                let (a, b) = match op {
                    Op::Return { a, b, .. } => (a, b),
                    Op::Return1 { a } => (a, 2),
                    _ => (0, 1),
                };
                let src = base + a as usize;
                let n = if b == 0 {
                    self.top - src
                } else {
                    b as usize - 1
                };
                if self.tbc.last().is_some_and(|&slot| slot >= base) {
                    // Close the to-be-closed variables first, then come back
                    // to this instruction (`Ret::Again`).
                    self.frames[fi].pc = pc;
                    let floor = base + proto.max_stack as usize;
                    return Ok(called(self.close_one_tbc(src + n, floor)?));
                }
                if self.hook.mask != 0 {
                    self.frames[fi].pc = pc;
                    if let Some(c) = self.hook_lua_return(src, n)? {
                        return Ok(called(c));
                    }
                }
                self.charge_steps(pc)?;
                self.return_from_lua(src, n);
                if self.concat_pending.is_some() {
                    Next::Dispatch
                } else {
                    Next::Switch
                }
            }
            Op::ForPrep { a, off } => {
                if self.for_prep(base + a as usize)? {
                    self.frames[fi].pc = (pc as isize + off as isize) as usize;
                }
                Next::Stay
            }
            Op::ForLoop { .. } | Op::TForLoop { .. } => Next::Stay,
            Op::TForPrep { a, off } => {
                self.mark_tbc(base + a as usize + 3)?;
                self.frames[fi].pc = (pc as isize + off as isize) as usize;
                Next::Stay
            }
            Op::TForCall { a, c } => {
                let a = base + a as usize;
                self.stack.copy_within(a..a + 3, a + 4);
                called(self.call_value(a + 4, 2, i32::from(c), Ret::Values)?)
            }
            Op::SetList { a, n, start } => {
                let a = base + a as usize;
                let n = if n == 0 { self.top - a - 1 } else { n as usize };
                self.set_list(a, n, start)?;
                Next::Stay
            }
            Op::Closure { a, idx } => {
                let inner = proto.protos[idx as usize].clone();
                let upvals = self.heap.closure(closure).upvals.clone();
                let c = self.make_closure(inner, &upvals, base, base + a as usize)?;
                self.stack[base + a as usize] = Value::Closure(c);
                Next::Stay
            }
            Op::VarargPrep { n } => {
                // The fixed parameters move above the varargs, the frame's
                // base with them; then the call hook, which a vararg
                // function's start leaves to this (C Lua's VARARGPREP).
                let Kind::Lua { nvarargs, tail, .. } = self.frames[fi].kind else {
                    return Ok(Next::Stay);
                };
                let (nargs, nparams) = (nvarargs as usize, n as usize);
                let extra = nargs.saturating_sub(nparams);
                if extra > 0 {
                    let new_base = base + nargs;
                    let room = WINDOW.max(proto.max_stack as usize + EXTRA);
                    // The arguments go past the registers: `again` would
                    // not keep them.
                    self.or_collect(Some(new_base), move |vm| vm.ensure_stack(new_base + room))?;
                    self.stack.copy_within(base..base + nparams, new_base);
                    self.frames[fi].base = new_base;
                }
                if let Kind::Lua { nvarargs, .. } = &mut self.frames[fi].kind {
                    *nvarargs = extra as u32;
                }
                if self.hook.mask != 0 {
                    return Ok(called(self.hook_entry(tail, pc)?));
                }
                Next::Stay
            }
            Op::Vararg { a, n } => {
                let Kind::Lua { nvarargs, .. } = self.frames[fi].kind else {
                    return Ok(Next::Stay);
                };
                let a = base + a as usize;
                let nvarargs = nvarargs as usize;
                let from = base - nvarargs;
                if n == 0 {
                    self.charge_values(nvarargs)?;
                    self.ensure_stack(a + nvarargs + EXTRA)?;
                    self.stack.copy_within(from..from + nvarargs, a);
                    self.top = a + nvarargs;
                } else {
                    for i in 0..n as usize - 1 {
                        self.stack[a + i] = if i < nvarargs {
                            self.stack[from + i]
                        } else {
                            Value::Nil
                        };
                    }
                }
                Next::Stay
            }
            Op::Close { a } => {
                let level = base + a as usize;
                self.close_upvals(level);
                if self.tbc.last().is_some_and(|&s| s >= level) {
                    self.frames[fi].pc = pc;
                    let top = base + proto.max_stack as usize;
                    return Ok(called(self.close_one_tbc(top, top)?));
                }
                Next::Stay
            }
            Op::Tbc { a } => {
                self.mark_tbc(base + a as usize)?;
                Next::Stay
            }
        })
    }

    fn arith_op(
        &mut self,
        op: ArithOp,
        base: usize,
        a: u8,
        x: Value,
        y: Value,
    ) -> Result<Next, RtError> {
        Ok(match self.arith_slow(op, x, y, base + a as usize)? {
            None => Next::Stay,
            Some(Called::Host) => Next::Host,
            Some(_) => Next::Switch,
        })
    }

    /// A tail call from Lua to Lua: the callee takes the caller's place.
    fn tail_call(
        &mut self,
        callee: ClosureRef,
        func: usize,
        nargs: usize,
        base: usize,
        fi: usize,
    ) -> Result<Called, RtError> {
        let frame = &self.frames[fi];
        let (dst, nres, ret) = (frame.func, frame.nres, frame.ret);
        self.close_upvals(base);
        self.stack.copy_within(func..func + nargs + 1, dst);
        self.frames.pop();
        self.push_lua(callee, dst, nargs, nres, ret, true)
    }

    /// A table for `NewTable` into the register at `at`, the first free.
    fn new_table_gc(&mut self, narr: usize, nhash: usize, at: usize) -> Result<TableRef, RtError> {
        self.check_gc_at(at);
        Ok(self.heap.new_table(narr, nhash)?)
    }

    /// A constructor's items `start + 1 ..= start + n`, nils too, into the
    /// array part, grown to hold them first, as C Lua's `OP_SETLIST`.
    fn set_list(&mut self, a: usize, n: usize, start: u32) -> Result<(), RtError> {
        let Value::Table(t) = self.stack[a] else {
            return Ok(());
        };
        self.charge_values(n)?;
        let last = start as usize + n;
        let crate::heap::Heap {
            tables,
            strings,
            mem,
            seed,
            ..
        } = &mut self.heap;
        tables
            .get_mut(t.idx, t.generation)
            .grow_array(last, strings, *seed, mem)?;
        for i in 1..=n {
            let v = self.stack[a + i];
            self.raw_set(t, Value::Int(i64::from(start) + i as i64), v)?;
        }
        Ok(())
    }

    /// A closure for `Closure` into the register at `at`, the first free.
    fn make_closure(
        &mut self,
        inner: Rc<Proto>,
        upvals: &[UpvalRef],
        base: usize,
        at: usize,
    ) -> Result<ClosureRef, RtError> {
        self.check_gc_at(at);
        let mut capture = |d: &UpvalDesc| {
            if d.in_stack {
                self.find_upval(base + d.idx as usize)
            } else {
                Ok(upvals[d.idx as usize])
            }
        };
        // A single capture needs no temporary vector.
        let ups: Rc<[UpvalRef]> = match inner.upvals.as_slice() {
            [d] => Rc::from([capture(d)?]),
            ds => {
                let mut ups = Vec::with_capacity(ds.len());
                for d in ds {
                    ups.push(capture(d)?);
                }
                Rc::from(ups)
            }
        };
        Ok(self.heap.new_closure(inner, ups)?)
    }

    /// Arithmetic beyond the fast paths: strings through their metatable,
    /// other metamethods, and the errors.
    fn arith_slow(
        &mut self,
        op: ArithOp,
        x: Value,
        y: Value,
        dst: usize,
    ) -> Result<Option<Called>, RtError> {
        if let Some(v) = self.arith_value(op, x, y)? {
            self.stack[dst] = v;
            return Ok(None);
        }
        self.arith_meta(op, x, y, dst)
    }

    // ---- to-be-closed variables ----

    fn mark_tbc(&mut self, slot: usize) -> Result<(), RtError> {
        let v = self.stack[slot];
        if matches!(v, Value::Nil | Value::Bool(false)) {
            return Ok(());
        }
        if self.metamethod(v, self.event(Event::Close)).is_nil() {
            // The name the compiler put on the instruction that marks it.
            let name = self
                .frames
                .last()
                .and_then(|f| {
                    let proto = self.proto_of(f)?;
                    match proto.name_of(f.pc.checked_sub(1)?, 0)? {
                        (NameKind::Local, n) => Some(crate::text::quoted_name(n)),
                        _ => None,
                    }
                })
                .unwrap_or(crate::text::Quoted(b"?"));
            return Err(self.rt_msg(format_args!("variable '{name}' got a non-closable value")));
        }
        // Even after a memory error we must be able to enter the closer:
        // its continuation, its Lua frame and its register window.
        self.ensure_stack(self.meta_slot() + CLOSE_ROOM)?;
        if self.frames.len() + 2 > self.frames.capacity()
            || self.conts.len() == self.conts.capacity()
        {
            self.heap
                .mem
                .grow_frames(&mut self.frames, Some(&mut self.conts), 2)?;
        }
        if self.unwinding.len() == self.unwinding.capacity() {
            let more = self.unwinding.len().max(1);
            self.heap.mem.charge(more * size_of::<RtError>())?;
            self.unwinding.reserve_exact(more);
        }
        if self.tbc.len() == self.tbc.capacity() {
            let more = self
                .heap
                .mem
                .grow_thread(self.tbc.len(), size_of::<usize>())?;
            self.tbc.reserve_exact(more);
        }
        self.tbc.push(slot);
        Ok(())
    }

    /// Calls `__close` of the last to-be-closed variable, its call placed
    /// at or above `top`.
    fn close_one_tbc(&mut self, top: usize, floor: usize) -> Result<Called, RtError> {
        let Some(slot) = self.tbc.pop() else {
            return Ok(Called::Done);
        };
        self.close_upvals(slot);
        let v = self.stack[slot];
        let h = self.metamethod(v, self.event(Event::Close));
        // Named as C Lua names it from the `Close` or `Return` that calls it.
        if !h.is_function() && self.metamethod(h, self.event(Event::Call)).is_nil() {
            return Err(self.rt_msg(format_args!(
                "attempt to call a {} value (metamethod 'close')",
                self.type_name_of(h)
            )));
        }
        // The variable is off the list, so the instruction run again would
        // pass it over: this collects for itself.
        let at = top.max(floor);
        self.or_collect(Some(at), move |vm| vm.ensure_stack(at + 3 + EXTRA))?;
        self.stack[at] = h;
        self.stack[at + 1] = v;
        self.stack[at + 2] = Value::Nil;
        let saved_top = self.top;
        let me = self.current;
        let ret = Ret::Again {
            top: saved_top as u32,
        };
        let r = self.call_or_collect(at + 3, move |vm| vm.call_value(at, 2, 0, ret));
        // A pending call needs its arguments up to the top. Ret::Again
        // restores the old top when it returns, even across a yield.
        if self.current == me && r.is_err() {
            self.top = saved_top;
        }
        r
    }

    // ---- numeric for ----

    fn for_error(&self, v: Value, what: &str) -> RtError {
        self.rt_msg(format_args!(
            "bad 'for' {what} (number expected, got {})",
            self.type_name_of(v)
        ))
    }

    /// Prepares a numeric loop at `a`; true if it runs no time.
    fn for_prep(&mut self, a: usize) -> Result<bool, RtError> {
        let (init, limit, step) = (self.stack[a], self.stack[a + 1], self.stack[a + 2]);
        if let (Value::Int(i), Value::Int(s)) = (init, step) {
            // A limit that is a string of a number counts as that number.
            let limit = self.to_number(limit).unwrap_or(limit);
            if s == 0 {
                return Err(self.rt_msg("'for' step is zero"));
            }
            let lim = match limit {
                Value::Int(l) => l,
                Value::Float(f) => {
                    if f.is_nan() {
                        return Ok(true);
                    }
                    let fl = if s < 0 { f.ceil() } else { f.floor() };
                    match float_to_int(fl) {
                        Some(l) => l,
                        None => {
                            if f > 0.0 {
                                if s < 0 {
                                    return Ok(true);
                                }
                                i64::MAX
                            } else {
                                if s > 0 {
                                    return Ok(true);
                                }
                                i64::MIN
                            }
                        }
                    }
                }
                other => return Err(self.for_error(other, "limit")),
            };
            if (s > 0 && i > lim) || (s < 0 && i < lim) {
                return Ok(true);
            }
            // The number of further iterations, computed without overflow.
            let count = if s > 0 {
                (lim as u64).wrapping_sub(i as u64) / s as u64
            } else {
                (i as u64).wrapping_sub(lim as u64) / ((-(s + 1)) as u64 + 1)
            };
            self.stack[a + 1] = Value::Int(count.min(i64::MAX as u64) as i64);
            if count > i64::MAX as u64 {
                // More iterations than fit: treat as "very many".
                self.stack[a + 1] = Value::Int(i64::MAX);
            }
            self.stack[a + 3] = Value::Int(i);
            return Ok(false);
        }
        // Strings that are numbers count, as C Lua's `tonumber` here.
        let to_f = |v: Value| match self.to_number(v) {
            Some(Value::Int(i)) => Some(i as f64),
            Some(Value::Float(f)) => Some(f),
            _ => None,
        };
        let Some(l) = to_f(limit) else {
            return Err(self.for_error(limit, "limit"));
        };
        let Some(s) = to_f(step) else {
            return Err(self.for_error(step, "step"));
        };
        let Some(i) = to_f(init) else {
            return Err(self.for_error(init, "initial value"));
        };
        if s == 0.0 {
            return Err(self.rt_msg("'for' step is zero"));
        }
        // Skipped only if the limit is passed already, C Lua's test: so a
        // NaN start or limit runs the body once (`for i = 0/0, 1`).
        let skip = if 0.0 < s { l < i } else { i < l };
        if skip {
            return Ok(true);
        }
        self.stack[a] = Value::Float(i);
        self.stack[a + 1] = Value::Float(l);
        self.stack[a + 2] = Value::Float(s);
        self.stack[a + 3] = Value::Float(i);
        Ok(false)
    }

    // ---- indexing ----

    /// Where a metamethod call made by the running Lua function goes.
    fn meta_slot(&self) -> usize {
        match self.frames.last() {
            Some(Frame {
                kind: Kind::Lua { closure, .. },
                base,
                ..
            }) => base + self.heap.closure(*closure).proto.max_stack as usize,
            Some(f) => f.base.max(self.top),
            None => self.top,
        }
    }

    /// Calls metamethod `h` with `args`; its first result per `ret`.
    fn call_meta(
        &mut self,
        event: &str,
        h: Value,
        args: &[Value],
        ret: Ret,
    ) -> Result<Called, RtError> {
        crate::cov::hit_str(event);
        if !h.is_function() && self.metamethod(h, self.event(Event::Call)).is_nil() {
            return Err(self.rt_msg(format_args!(
                "attempt to call a {} value (metamethod '{event}')",
                self.type_name_of(h)
            )));
        }
        let at = self.meta_slot();
        self.ensure_stack(at + args.len() + 1 + EXTRA)?;
        self.stack[at] = h;
        for (i, v) in args.iter().enumerate() {
            self.stack[at + 1 + i] = *v;
        }
        let nres = if matches!(ret, Ret::Discard) { 0 } else { 1 };
        self.call_value(at, args.len(), nres, ret)
    }

    /// `R[dst] = t[key]` with metamethods. `None`: done; `Some`: a call was
    /// made, whose result goes to `dst`.
    pub(crate) fn index_into(
        &mut self,
        t: Value,
        key: Value,
        dst: usize,
    ) -> Result<Option<Called>, RtError> {
        match self.index_or_handler(t, key, true)? {
            Ok(v) => {
                self.stack[dst] = v;
                Ok(None)
            }
            Err((h, t)) => Ok(Some(self.call_meta(
                "index",
                h,
                &[t, key],
                Ret::Store(dst),
            )?)),
        }
    }

    /// `t[key]`: the value, or the `__index` function to call for it and
    /// what to call it with before the key: the value indexed at its level
    /// of the chain. `in_lua` as for `lt_or_handler`.
    #[inline(always)]
    #[allow(clippy::type_complexity)]
    pub(crate) fn index_or_handler(
        &mut self,
        t: Value,
        key: Value,
        in_lua: bool,
    ) -> Result<Result<Value, (Value, Value)>, RtError> {
        let mut t = t;
        for depth in 0..MAX_META_CHAIN {
            // Each level past the first is a lookup of its own.
            if depth > 0 {
                self.charge_steps(1)?;
            }
            if let Value::Table(tr) = t {
                let v = self.raw_get(tr, key);
                if !v.is_nil() {
                    return Ok(Ok(v));
                }
            }
            let h = self.metamethod(t, self.event(Event::Index));
            if h.is_nil() {
                return match t {
                    Value::Table(_) => Ok(Ok(Value::Nil)),
                    _ => Err(self.index_error(t, depth, in_lua)),
                };
            }
            if h.is_function() {
                return Ok(Err((h, t)));
            }
            t = h;
        }
        Err(self.error_from(in_lua, "'__index' chain too long; possible loop"))
    }

    /// `t` cannot be indexed, `depth` levels down a chain: past the first,
    /// it is no variable.
    #[cold]
    fn index_error(&self, t: Value, depth: usize, in_lua: bool) -> RtError {
        let info = std::fmt::from_fn(|out| {
            if in_lua && depth == 0 {
                write!(out, "{}", self.varinfo(0))
            } else {
                Ok(())
            }
        });
        let msg = format_args!("attempt to index a {} value{info}", self.type_name_of(t));
        self.error_from(in_lua, msg)
    }

    /// `t[key] = val` with metamethods.
    pub(crate) fn newindex(
        &mut self,
        t: Value,
        key: Value,
        val: Value,
    ) -> Result<Option<Called>, RtError> {
        match self.newindex_or_handler(t, key, val, true)? {
            None => Ok(None),
            Some((h, t)) => Ok(Some(self.call_meta(
                "newindex",
                h,
                &[t, key, val],
                Ret::Discard,
            )?)),
        }
    }

    /// `t[key] = val`: done (`None`), or the `__newindex` function to call
    /// for it and what to call it with before the key and the value, as
    /// `index_or_handler` gives them.
    #[inline]
    pub(crate) fn newindex_or_handler(
        &mut self,
        t: Value,
        key: Value,
        val: Value,
        in_lua: bool,
    ) -> Result<Option<(Value, Value)>, RtError> {
        let mut t = t;
        for depth in 0..MAX_META_CHAIN {
            if depth > 0 {
                self.charge_steps(1)?;
            }
            let h = match t {
                // A key that is there is set there.
                Value::Table(tr)
                    if self.heap.table(tr).meta.is_none() || !self.raw_get(tr, key).is_nil() =>
                {
                    Value::Nil
                }
                _ => self.metamethod(t, self.event(Event::NewIndex)),
            };
            if h.is_nil() {
                let Value::Table(tr) = t else {
                    return Err(self.index_error(t, depth, in_lua));
                };
                self.raw_set(tr, key, val)?;
                return Ok(None);
            }
            if h.is_function() {
                return Ok(Some((h, t)));
            }
            t = h;
        }
        Err(self.error_from(in_lua, "'__newindex' chain too long; possible loop"))
    }

    /// `#x`: the length, or the `__len` to call with `x`, twice, for it.
    /// `in_lua` as for `lt_or_handler`.
    #[inline]
    pub(crate) fn len_or_handler(
        &self,
        x: Value,
        in_lua: bool,
    ) -> Result<Result<i64, Value>, RtError> {
        if let Value::Str(s) = x {
            return Ok(Ok(self.heap.str(s).len() as i64));
        }
        let h = self.metamethod(x, self.event(Event::Len));
        if !h.is_nil() {
            return Ok(Err(h));
        }
        if let Value::Table(t) = x {
            return Ok(Ok(self.raw_len(t)));
        }
        let info = std::fmt::from_fn(|out| {
            if in_lua {
                write!(out, "{}", self.varinfo(1))
            } else {
                Ok(())
            }
        });
        let msg = format_args!(
            "attempt to get length of a {} value{info}",
            self.type_name_of(x)
        );
        Err(self.error_from(in_lua, msg))
    }

    // ---- arithmetic ----

    /// Arithmetic on numbers; `None` if an operand is not a number.
    pub(crate) fn arith_value(
        &self,
        op: ArithOp,
        x: Value,
        y: Value,
    ) -> Result<Option<Value>, RtError> {
        self.arith_value_from(op, x, y, true)
    }

    /// As `arith_value`; `in_lua` false for a library function (the
    /// string metamethods), whose errors have no position and no names, as
    /// C Lua's from inside a C function.
    pub(crate) fn arith_value_from(
        &self,
        op: ArithOp,
        x: Value,
        y: Value,
        in_lua: bool,
    ) -> Result<Option<Value>, RtError> {
        let info = |slot| {
            std::fmt::from_fn(move |out| {
                if in_lua {
                    write!(out, "{}", self.varinfo(slot))
                } else {
                    Ok(())
                }
            })
        };
        if op.is_bitwise() {
            let to_int = |v: Value| -> Result<Option<i64>, ()> {
                match v {
                    Value::Int(i) => Ok(Some(i)),
                    Value::Float(f) => float_to_int(f).map(Some).ok_or(()),
                    _ => Ok(None),
                }
            };
            let is_num = |v: Value| matches!(v, Value::Int(_) | Value::Float(_));
            let (p, q) = match (to_int(x), to_int(y)) {
                (Ok(Some(p)), Ok(Some(q))) => (p, q),
                // A float with no integer value is an error only when both
                // are numbers; otherwise a metamethod may take it.
                _ if !(is_num(x) && is_num(y)) => return Ok(None),
                (Err(()), _) => {
                    return Err(self.error_from(
                        in_lua,
                        format_args!("number{} has no integer representation", info(1)),
                    ));
                }
                (Ok(Some(_)), Err(())) => {
                    return Err(self.error_from(
                        in_lua,
                        format_args!("number{} has no integer representation", info(2)),
                    ));
                }
                _ => return Ok(None),
            };
            return Ok(Some(Value::Int(match op {
                ArithOp::BAnd => p & q,
                ArithOp::BOr => p | q,
                ArithOp::BXor => p ^ q,
                ArithOp::Shl => shift_left(p, q),
                _ => shift_left(p, q.wrapping_neg()),
            })));
        }
        match (x, y) {
            (Value::Int(p), Value::Int(q)) => {
                let v = match op {
                    ArithOp::Add => Value::Int(p.wrapping_add(q)),
                    ArithOp::Sub => Value::Int(p.wrapping_sub(q)),
                    ArithOp::Mul => Value::Int(p.wrapping_mul(q)),
                    ArithOp::IDiv => {
                        if q == 0 {
                            return Err(self.error_from(in_lua, "attempt to divide by zero"));
                        }
                        Value::Int(int_floor_div(p, q))
                    }
                    ArithOp::Mod => {
                        if q == 0 {
                            return Err(self.error_from(in_lua, "attempt to perform 'n%0'"));
                        }
                        Value::Int(int_mod(p, q))
                    }
                    ArithOp::Div => Value::Float(p as f64 / q as f64),
                    _ => Value::Float((p as f64).powf(q as f64)),
                };
                Ok(Some(v))
            }
            (Value::Int(_) | Value::Float(_), Value::Int(_) | Value::Float(_)) => {
                let f = |v: Value| match v {
                    Value::Int(i) => i as f64,
                    Value::Float(f) => f,
                    _ => 0.0,
                };
                let (p, q) = (f(x), f(y));
                Ok(Some(Value::Float(match op {
                    ArithOp::Add => p + q,
                    ArithOp::Sub => p - q,
                    ArithOp::Mul => p * q,
                    ArithOp::Div => p / q,
                    ArithOp::Mod => float_mod(p, q),
                    ArithOp::IDiv => float_floor_div(p, q),
                    _ => p.powf(q),
                })))
            }
            _ => Ok(None),
        }
    }

    /// Arithmetic through a metamethod, or the error.
    fn arith_meta(
        &mut self,
        op: ArithOp,
        x: Value,
        y: Value,
        dst: usize,
    ) -> Result<Option<Called>, RtError> {
        let ev = self.arith_event(op);
        let mut h = self.metamethod(x, ev);
        if h.is_nil() {
            h = self.metamethod(y, ev);
        }
        if h.is_nil() {
            return Err(self.arith_error(op, x, y));
        }
        Ok(Some(self.call_meta(
            &op.event()[2..],
            h,
            &[x, y],
            Ret::Store(dst),
        )?))
    }

    fn arith_error(&self, op: ArithOp, x: Value, y: Value) -> RtError {
        let is_num = |v: Value| matches!(v, Value::Int(_) | Value::Float(_));
        // The operand to blame: the first that is not a number.
        let (bad, slot) = if !is_num(x) { (x, 1) } else { (y, 2) };
        if op.is_bitwise() {
            if is_num(x) && is_num(y) {
                return self.rt_msg("number has no integer representation");
            }
            return self.rt_msg(format_args!(
                "attempt to perform bitwise operation on a {} value{}",
                self.type_name_of(bad),
                self.varinfo(slot)
            ));
        }
        self.rt_msg(format_args!(
            "attempt to perform arithmetic on a {} value{}",
            self.type_name_of(bad),
            self.varinfo(slot)
        ))
    }

    fn unary(&mut self, op: UnaryOp, x: Value, dst: usize) -> Result<Option<Called>, RtError> {
        match op {
            UnaryOp::Not => {
                self.stack[dst] = Value::Bool(!x.truthy());
                Ok(None)
            }
            UnaryOp::Neg => match x {
                Value::Int(i) => {
                    self.stack[dst] = Value::Int(i.wrapping_neg());
                    Ok(None)
                }
                Value::Float(f) => {
                    self.stack[dst] = Value::Float(-f);
                    Ok(None)
                }
                _ => {
                    let h = self.metamethod(x, self.event(Event::Unm));
                    if h.is_nil() {
                        return Err(self.rt_msg(format_args!(
                            "attempt to perform arithmetic on a {} value{}",
                            self.type_name_of(x),
                            self.varinfo(1)
                        )));
                    }
                    Ok(Some(self.call_meta("unm", h, &[x, x], Ret::Store(dst))?))
                }
            },
            UnaryOp::BNot => {
                let i = match x {
                    Value::Int(i) => Some(i),
                    Value::Float(f) => match float_to_int(f) {
                        Some(i) => Some(i),
                        None => {
                            return Err(self.rt_msg(format_args!(
                                "number{} has no integer representation",
                                self.varinfo(1)
                            )));
                        }
                    },
                    _ => None,
                };
                if let Some(i) = i {
                    self.stack[dst] = Value::Int(!i);
                    return Ok(None);
                }
                let h = self.metamethod(x, self.event(Event::BNot));
                if h.is_nil() {
                    return Err(self.rt_msg(format_args!(
                        "attempt to perform bitwise operation on a {} value{}",
                        self.type_name_of(x),
                        self.varinfo(1)
                    )));
                }
                Ok(Some(self.call_meta("bnot", h, &[x, x], Ret::Store(dst))?))
            }
            UnaryOp::Len => match self.len_or_handler(x, true)? {
                Ok(n) => {
                    self.stack[dst] = Value::Int(n);
                    Ok(None)
                }
                Err(h) => Ok(Some(self.call_meta("len", h, &[x, x], Ret::Store(dst))?)),
            },
        }
    }

    // ---- concatenation ----

    /// The strings and numbers in the slots from `first` up to `top`, as
    /// one string.
    fn join(&mut self, first: usize, top: usize) -> Result<Value, RtError> {
        let mut len = 0usize;
        for i in first..top {
            len = len
                .checked_add(match self.stack[i] {
                    Value::Str(s) => self.heap.str(s).len(),
                    _ => 24,
                })
                .ok_or_else(RtError::memory)?;
        }
        // Most joins fit on the stack, including a pair of numbers.
        let mut small = [0u8; 64];
        let mut large = Vec::new();
        let _room;
        if len > small.len() {
            _room = self.heap.mem.temporary(len)?;
            large
                .try_reserve_exact(len)
                .map_err(|_| RtError::memory())?;
        }
        let mut used = 0;
        for &v in &self.stack[first..top] {
            let number;
            let bytes = match v {
                Value::Str(s) => self.heap.bytes(s),
                _ => {
                    number = self.tostring_basic(v).unwrap_or_default();
                    &number
                }
            };
            if len > small.len() {
                large.extend_from_slice(bytes);
            } else {
                let end = used + bytes.len();
                small[used..end].copy_from_slice(bytes);
                used = end;
            }
        }
        self.new_string(if len > small.len() {
            &large
        } else {
            &small[..used]
        })
    }

    /// Concatenates `R[b..b+total]` into `R[a]`, right to left as Lua does,
    /// calling `__concat` where a pair is not strings or numbers. Each join
    /// and each call collects for itself: what was joined before it is
    /// joined.
    fn concat(&mut self, a: usize, b: usize, total: usize) -> Result<Called, RtError> {
        let joinable = |v: Value| matches!(v, Value::Str(_) | Value::Int(_) | Value::Float(_));
        let mut total = total;
        while total > 1 {
            let top = b + total;
            let (x, y) = (self.stack[top - 2], self.stack[top - 1]);
            if joinable(x) && joinable(y) {
                // As many joinable values as there are, from the right.
                let mut first = top - 2;
                while first > b && joinable(self.stack[first - 1]) {
                    first -= 1;
                }
                match self.join(first, top) {
                    Ok(s) => {
                        self.no_retry = false;
                        self.stack[first] = s;
                        total -= top - first - 1;
                    }
                    // This round once more.
                    Err(e) if self.collected_for(&e, Some(top)) => {}
                    Err(e) => return Err(e),
                }
            } else {
                let mut h = self.metamethod(x, self.event(Event::Concat));
                if h.is_nil() {
                    h = self.metamethod(y, self.event(Event::Concat));
                }
                if h.is_nil() {
                    let (bad, slot) = if joinable(x) {
                        (y, total)
                    } else {
                        (x, total - 1)
                    };
                    return Err(self.rt_msg(format_args!(
                        "attempt to concatenate a {} value{}",
                        self.type_name_of(bad),
                        self.varinfo(slot.min(255) as u8)
                    )));
                }
                let ret = Ret::Concat {
                    a: a as u32,
                    b: b as u32,
                    total: total as u32,
                };
                match self
                    .call_or_collect(top, move |vm| vm.call_meta("concat", h, &[x, y], ret))?
                {
                    // A native metamethod is done already: go on here.
                    Called::Done => match self.concat_pending.take() {
                        Some((_, _, t)) => total = t,
                        None => return Ok(Called::Done),
                    },
                    other => return Ok(other),
                }
            }
        }
        self.stack[a] = self.stack[b];
        Ok(Called::Done)
    }

    // ---- comparison ----

    /// `x == y`; `Err(called)` when `__eq` was called (its result decides).
    fn equals(&mut self, x: Value, y: Value) -> Result<Result<bool, Called>, RtError> {
        match self.eq_or_handler(x, y) {
            Ok(r) => Ok(Ok(r)),
            Err(h) => {
                let k = self.pending_k();
                Ok(Err(self.call_meta("eq", h, &[x, y], Ret::Cond { k })?))
            }
        }
    }

    /// `x == y`: the answer, or the `__eq` to call with them for it.
    #[inline]
    pub(crate) fn eq_or_handler(&self, x: Value, y: Value) -> Result<bool, Value> {
        if self.heap.raw_eq(x, y) {
            return Ok(true);
        }
        let (Value::Table(_), Value::Table(_)) = (x, y) else {
            return Ok(false);
        };
        let mut h = self.metamethod(x, self.event(Event::Eq));
        if h.is_nil() {
            h = self.metamethod(y, self.event(Event::Eq));
        }
        if h.is_nil() { Ok(false) } else { Err(h) }
    }

    /// The `k` of the comparison instruction now running.
    fn pending_k(&self) -> bool {
        if let Some(frame) = self.frames.last()
            && let Some(
                Op::Eq { k, .. }
                | Op::Lt { k, .. }
                | Op::Le { k, .. }
                | Op::EqI { k, .. }
                | Op::LtI { k, .. }
                | Op::LeI { k, .. }
                | Op::GtI { k, .. }
                | Op::GeI { k, .. },
            ) = self
                .proto_of(frame)
                .and_then(|p| p.code.get(frame.pc.saturating_sub(1)))
        {
            return *k;
        }
        true
    }

    /// `x < y` (or `<=`) beyond two numbers of one kind, its metamethod
    /// called for the comparison instruction running.
    fn less(
        &mut self,
        x: Value,
        y: Value,
        le: bool,
        k: bool,
    ) -> Result<Result<bool, Called>, RtError> {
        match self.lt_or_handler(x, y, le, true)? {
            Ok(r) => Ok(Ok(r)),
            Err(h) => Ok(Err(self.call_meta(
                if le { "le" } else { "lt" },
                h,
                &[x, y],
                Ret::Cond { k },
            )?)),
        }
    }

    /// `x < y` (or `<=`) beyond two numbers of one kind: the answer, or
    /// the metamethod to call with `x` and `y` for it. An error names the
    /// line running when `in_lua`; from a library function it names none,
    /// as C Lua's, raised in C.
    pub(crate) fn lt_or_handler(
        &mut self,
        x: Value,
        y: Value,
        le: bool,
        in_lua: bool,
    ) -> Result<Result<bool, Value>, RtError> {
        let r = match (x, y) {
            (Value::Int(p), Value::Float(q)) => Some(if le {
                le_int_float(p, q)
            } else {
                lt_int_float(p, q)
            }),
            (Value::Float(p), Value::Int(q)) => Some(if le {
                le_float_int(p, q)
            } else {
                lt_float_int(p, q)
            }),
            (Value::Str(p), Value::Str(q)) => {
                let (p, q) = (self.heap.bytes(p), self.heap.bytes(q));
                self.heap.strings.add_work(p.len().min(q.len()));
                Some(if le { p <= q } else { p < q })
            }
            _ => None,
        };
        if let Some(r) = r {
            return Ok(Ok(r));
        }
        let ev = self.event(if le { Event::Le } else { Event::Lt });
        let mut h = self.metamethod(x, ev);
        if h.is_nil() {
            h = self.metamethod(y, ev);
        }
        if h.is_nil() {
            let (tx, ty) = (self.type_name_of(x), self.type_name_of(y));
            return Err(if tx == ty {
                self.error_from(in_lua, format_args!("attempt to compare two {tx} values"))
            } else {
                self.error_from(in_lua, format_args!("attempt to compare {tx} with {ty}"))
            });
        }
        Ok(Err(h))
    }

    // ---- host entry ----

    /// Make room before importing any arguments. A retry can then
    /// collect without copying a second set of roots for the arguments.
    pub(crate) fn prepare_call(&mut self, nargs: usize) -> Result<usize, RtError> {
        let at = self.live_top(None);
        self.ensure_stack(at + nargs + 2 + MIN_NATIVE_STACK)?;
        if self.frames.len() == self.frames.capacity() {
            self.heap.mem.grow_frames(&mut self.frames, None, 1)?;
        }
        Ok(at)
    }

    /// Enters the call with its arguments already at `at + 2`.
    pub(crate) fn start_call(
        &mut self,
        at: usize,
        f: Value,
        nargs: usize,
    ) -> Result<usize, RtError> {
        let guards = self.guards().with(true, None);
        self.frames.push(Frame {
            func: at,
            base: at,
            pc: 0,
            nres: -1,
            guards,
            ret: Ret::Values,
            kind: Kind::Boundary,
        });
        let func = at + 1;
        self.stack[func] = f;
        if let Err(e) = self.call_or_collect(func + 1 + nargs, |vm| match f {
            Value::Closure(c) => vm.push_lua(c, func, nargs, -1, Ret::Values, false),
            _ => vm.call_value(func, nargs, -1, Ret::Values),
        }) {
            self.unwind_entry(e)?;
        }
        Ok(func)
    }

    /// Even the first call may already have a catcher or be running on
    /// another thread. Only an error that reaches the boundary ends it.
    fn unwind_entry(&mut self, e: RtError) -> Result<(), RtError> {
        if let Err(e) = self.unwind(e) {
            self.end_call();
            return Err(e);
        }
        Ok(())
    }

    /// Pops the boundary frame of a finished call; its results are from
    /// `func` to `top`.
    pub(crate) fn end_call(&mut self) {
        if let Some(Frame {
            kind: Kind::Boundary,
            ..
        }) = self.frames.last()
            && let Some(frame) = self.frames.pop()
        {
            // Nothing above the call's place is in use any more; the
            // collector must not keep what is left there alive.
            self.top = frame.base;
        }
        if self.frames.is_empty() {
            self.top = 0;
            self.tbc.clear();
        }
    }

    /// Takes the pending host call: the function and what
    /// to give back to `host_results` or `host_failed`. Its slots stay
    /// reserved until then.
    #[inline]
    pub(crate) fn take_pending(&mut self) -> Option<(Pending, Rc<crate::api::HostFn>)> {
        let p = self.pending.take()?;
        let NativeKind::Host(f) = &self.heap.native(p.native).kind else {
            return None;
        };
        let f = f.clone();
        self.host_floor = (self.current, (p.func + 1 + p.nargs) as u32);
        Some((p, f))
    }

    // With the right arity and no hook, scalar results can go directly
    // to the caller, without a second move down the stack.
    #[inline(always)]
    pub(crate) fn host_scalars(&mut self, p: &Pending, values: &[Value]) -> bool {
        let n = values.len();
        if p.nres as usize == n
            && matches!(p.ret, Ret::Values)
            && self.hook.mask == 0
            && n <= VALUES_PER_STEP
        {
            if let [v] = values {
                self.stack[p.func] = *v;
            } else {
                for (dst, src) in self.stack[p.func..p.func + n].iter_mut().zip(values) {
                    *dst = *src;
                }
            }
            self.top = p.func + n;
            return true;
        }
        false
    }

    /// Puts the host function's results in place and goes on. If it cannot,
    /// the host function failed (`host_failed`), whose slots are still kept.
    #[inline(always)]
    pub(crate) fn host_results(&mut self, p: Pending, count: usize) -> Result<(), RtError> {
        let src = p.func + 1;
        // A return hook may need a collection to push its continuation.
        if self.hook.mask != 0 {
            self.host_floor.1 = (src + count) as u32;
        }
        self.native_return(p.func, src, count, p.nres, p.ret)?;
        Ok(())
    }

    /// The host function `native` failed: raise its error where it was
    /// called. An argument error is the engine's own, as a library
    /// function's: "f.lua:3: bad argument #1 to 'f' (string expected, got
    /// table)", for the script and, if it is not caught, for the host.
    /// Other errors reach the host as it made them.
    pub(crate) fn host_failed(&mut self, native: NativeRef, e: RtError) -> Result<(), RtError> {
        let e = match &*e.0 {
            Raised::Host(h) => match &**h {
                crate::Error::BadArgument { pos, cause } => {
                    let text = self.arg_message(
                        self.call_site_name(),
                        Some(native),
                        pos.saturating_sub(1),
                        cause.argument_problem(),
                    );
                    self.rt_msg(text)
                }
                _ => e,
            },
            _ => e,
        };
        // An xpcall handler's traceback names it, as a library function's.
        self.raised_by = Some(native);
        self.unwind(e)
    }

    /// Registers a library function.
    pub(crate) fn builtin(&mut self, name: &'static str, f: Builtin) -> Result<Value, MemoryError> {
        self.builtin_named(std::borrow::Cow::Borrowed(name), f)
    }

    /// Registers a library function under a name made at run time.
    pub(crate) fn builtin_named(
        &mut self,
        name: std::borrow::Cow<'static, str>,
        f: Builtin,
    ) -> Result<Value, MemoryError> {
        let n = self.heap.new_native(Native {
            kind: NativeKind::Builtin(f),
            upvals: Box::new([]),
            shown: 0,
            name,
        })?;
        Ok(Value::Native(n))
    }
}

impl Cont {
    pub(crate) fn owned(&self) -> usize {
        use crate::stdlib::LibCont;
        match self {
            Cont::Lib(LibCont::Gsub(s)) => size_of_val(&**s),
            Cont::Lib(LibCont::Print(s)) => size_of_val(&**s),
            Cont::Lib(LibCont::Load(s)) => size_of_val(&**s),
            Cont::Lib(LibCont::Format(s)) => size_of_val(&**s),
            Cont::Lib(LibCont::Concat(s)) => size_of_val(&**s),
            _ => 0,
        }
    }

    /// The values this continuation holds, for the collector.
    pub(crate) fn values(&self, out: &mut Vec<Value>) {
        match self {
            Cont::Xpcall { handler } => out.push(*handler),
            Cont::Lib(lib) => lib.values(out),
            _ => {}
        }
    }
}

// A waiting library function's state lies in `Vm::conts` itself, so that
// asking for a call allocates nothing: what is larger goes behind a box
// the function makes once and hands along.
const _: () = assert!(size_of::<crate::stdlib::LibCont>() <= 24);
const _: () = assert!(size_of::<Cont>() <= 24);

#[cfg(test)]
mod frame_tests {
    use super::*;
    use crate::{Lua, LuaOptions, StdLib};

    #[test]
    fn a_finalizer_leaves_no_return_event_for_the_hook() {
        for hook in ["host", "function() host() end"] {
            let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
            let calls = std::rc::Rc::new(std::cell::Cell::new(0));
            let count = calls.clone();
            let host = lua
                .create_function(move |lua, _: crate::MultiValue| {
                    count.set(count.get() + 1);
                    if count.get() <= 10 {
                        lua.create_table()?
                            .set_metatable(Some(lua.globals().get("mt")?))?;
                        lua.gc_collect()?;
                    }
                    Ok(())
                })
                .unwrap();
            lua.globals().set("host", host).unwrap();
            lua.load(format!(
                "ran = 0
                 mt = {{__gc = function() ran = ran + 1 end}}
                 local function f() end
                 debug.sethook({hook}, 'r')
                 f()
                 debug.sethook()"
            ))
            .exec()
            .unwrap();
            assert_eq!(calls.get(), 2, "{hook}");
            assert_eq!(lua.globals().get::<i64>("ran").unwrap(), 2);
        }
    }

    #[test]
    fn finalizer_warning_with_no_room() {
        let lua = Lua::new();
        let seen = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = seen.clone();
        lua.set_warning_function(move |s| flag.set(s == "error in __gc (not enough memory)"));
        lua.set_warnings(true);
        lua.set_memory_limit(lua.used_memory()).unwrap();
        lua.inner.vm.borrow_mut().warn_error(Value::Nil);
        assert!(seen.get());
    }

    #[test]
    fn host_collection_runs_finalizers_before_the_script_resumes() {
        let lua = Lua::new();
        let collect = lua
            .create_function(|lua, ()| {
                lua.gc_collect()?;
                assert!(!lua.globals().get::<bool>("done")?);
                Ok((lua.create_table()?, 42))
            })
            .unwrap();
        lua.globals().set("collect", collect).unwrap();
        lua.load(
            "done = false
             setmetatable({}, {__gc = function() done = true end})
             local t, n = collect()
             local ran = done
             assert(ran and type(t) == 'table' and n == 42)",
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn host_results_past_the_window_survive_a_finalizer() {
        let lua = Lua::new();
        let collect = lua
            .create_function(|lua, ()| {
                lua.gc_collect()?;
                let t = crate::Value::Table(lua.create_table()?);
                Ok(crate::MultiValue::from_vec(vec![t; 512]))
            })
            .unwrap();
        lua.globals().set("collect", collect).unwrap();
        let gc = lua.create_function(|lua, ()| lua.gc_collect()).unwrap();
        lua.globals().set("gc", gc).unwrap();
        lua.load(
            "local ran = false
             local function tail() return collect() end
             setmetatable({}, {__gc = function() gc() ran = true end})
             local function check(ok, ...)
               assert(ran and ok and select('#', ...) == 512)
               local first = ...
               first.x = 42
               assert(select(512, ...).x == 42)
             end
             check(pcall(tail))",
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn unreachable_buffers_drive_collection() {
        let lua = Lua::new();
        lua.gc_collect().unwrap();
        let before = lua.used_memory();
        for _ in 0..100 {
            let mut buffer = lua.create_buffer().unwrap();
            buffer.push(&[0; 100_000]).unwrap();
            let f = lua.create_function(move |_, ()| Ok(buffer.len())).unwrap();
            drop(f);
        }
        assert!(
            lua.used_memory() < before + 2_000_000,
            "{}",
            lua.used_memory()
        );
    }

    #[test]
    fn dropped_buffer_does_not_start_a_cycle() {
        let lua = Lua::new();
        lua.gc_collect().unwrap();
        let epoch = lua.inner.vm.borrow().heap.epoch;
        let mut buffer = lua.create_buffer().unwrap();
        buffer.push(&vec![0; 1 << 20]).unwrap();
        drop(buffer);
        let mut vm = lua.inner.vm.borrow_mut();
        vm.check_gc();
        assert_eq!(vm.heap.epoch, epoch);
    }

    #[test]
    fn a_failed_reader_releases_its_continuation() {
        let lua = Lua::new();
        lua.load("assert(load(function() error('reader failed') end) == nil)")
            .exec()
            .unwrap();
        lua.gc_collect().unwrap();
        inventory(&lua);
    }

    #[test]
    fn paused_library_buffers_follow_the_thread() {
        let lua = Lua::new();
        let f: crate::Function = lua
            .load(
                "local part=string.rep('x',65536)
             return function()
               local t=setmetatable({}, {__tostring=function()
                 for i=1,10000 do end
                 return part
               end})
               return #string.format('%s%s',part,t)
             end",
            )
            .eval()
            .unwrap();
        let held = || {
            let vm = lua.inner.vm.borrow();
            vm.heap.mem.live() - vm.heap.mem.used
        };
        let mut call = f.start(()).unwrap();
        assert!(matches!(
            call.resume((), Some(1000)).unwrap(),
            crate::Poll::Paused
        ));
        assert_eq!(held(), 65536);
        let mut other = f.start(()).unwrap();
        assert!(matches!(
            other.resume((), Some(1000)).unwrap(),
            crate::Poll::Paused
        ));
        assert_eq!(held(), 131072);
        drop(other);
        lua.gc_collect().unwrap();
        assert_eq!(held(), 65536);
        assert!(matches!(
            call.resume((), None).unwrap(),
            crate::Poll::Done(_)
        ));
        assert_eq!(held(), 0);
    }

    #[test]
    fn emergency_collection_calling_a_line_hook() {
        let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
        let limit = lua
            .create_function(|lua, ()| lua.set_memory_limit(lua.used_memory() - 10_000))
            .unwrap();
        lua.globals().set("limit", limit).unwrap();
        let (hits, ran) = lua
            .load(
                "collectgarbage('stop')
                 local hits, ran = 0, false
                 local function hook() hits = hits + 1 end
                 setmetatable({}, {__gc = function() ran = true end})
                 local garbage = string.rep('x', 100000)
                 garbage = nil
                 debug.sethook(hook, '') limit() debug.sethook(hook, 'l')
                 local x = 1 x = x + 1 debug.sethook()
                 return hits, ran",
            )
            .eval::<(i64, bool)>()
            .unwrap();
        assert!(ran);
        assert_eq!(hits, 1);
    }

    #[test]
    fn trimmed_threads_restore_their_closers_on_resume_and_close() {
        let lua = Lua::new();
        lua.load(
            "local function f(dead)
                 local x <close> = setmetatable({}, {__close = function(_, e)
                     closed = closed + (e and e.n or 1)
                 end})
                 if dead then error({n = 10}) end
                 coroutine.yield()
             end
             closed = 0
             a, b, c = coroutine.create(f), coroutine.create(f), coroutine.create(f)
             assert(coroutine.resume(a))
             assert(coroutine.resume(b))
             assert(not coroutine.resume(c, true))",
        )
        .exec()
        .unwrap();
        lua.gc_collect().unwrap();
        lua.gc_collect().unwrap();
        {
            let vm = lua.inner.vm.borrow();
            let mut trimmed = 0;
            for s in &vm.saved {
                if !s.tbc.is_empty() {
                    assert!(s.stack.len() < WINDOW);
                    trimmed += 1;
                }
            }
            assert_eq!(trimmed, 3);
        }
        lua.load(
            "assert(coroutine.resume(a))
             assert(coroutine.close(b))
             local ok, err = coroutine.close(c)
             assert(not ok and err.n == 10 and closed == 12)",
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn protected_wrap_after_waiting_stack_shrinks() {
        Lua::new()
            .load(
                "local w = coroutine.wrap(function()
                     collectgarbage()
                     return table.unpack({}, 1, 900000)
                 end)
                 local function holding(f, ...)
                     local a, b = f()
                     return a, b, select('#', ...)
                 end
                 local a, b, n = holding(function() return (pcall(w)) end,
                                         table.unpack({}, 1, 120000))
                 assert(a == false and b == nil and n == 120000)",
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn waiting_for_more_results_than_the_native_stack() {
        Lua::new()
            .load(
                "local function holding(f, ...)
                     local a,b,c,d,e,f1,g,h,i,j,k,l,m,n,o,p,q,r,s,t,u,v,w,x,y,
                           a1,b1,c1,d1,e1,f2,g1,h1,i1,j1,k1,l1,m1,n1,o1,z =
                         f(table.unpack({}, 1, 30))
                     assert(a == 1 and z == nil)
                 end
                 holding(coroutine.wrap(function() collectgarbage() return 1 end),
                         table.unpack({}, 1, 3000))",
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn waiting_stack_cannot_grow_to_catch_an_error() {
        let lua = Lua::new();
        let limit = lua
            .create_function(|lua, ()| lua.set_memory_limit(lua.used_memory()))
            .unwrap();
        lua.globals().set("limit", limit).unwrap();
        let result = lua
            .load(
                "local w = coroutine.wrap(function()
                     collectgarbage()
                     limit()
                     coroutine.yield(1)
                 end)
                 local function holding(f, ...) return f(), ... end
                 return holding(function() return (pcall(w)) end,
                                table.unpack({}, 1, 120000))",
            )
            .exec();
        assert!(
            matches!(result, Err(crate::Error::MemoryError(_))),
            "{result:?}"
        );
    }

    #[test]
    fn finalizer_blocks_collection_across_calls() {
        let lua = Lua::new();
        let host = lua
            .create_function(|lua, ()| lua.load("return collectgarbage()").eval::<Option<i64>>())
            .unwrap();
        lua.globals().set("host", host).unwrap();
        lua.load(
            "local log = ''
             local w
             local function gc(o)
                 log = log .. o[1]
                 w = coroutine.wrap(function()
                     coroutine.yield(collectgarbage() == nil)
                     return collectgarbage()
                 end)
                 if w() then log = log .. 'y' end
                 if coroutine.wrap(collectgarbage)() == nil then log = log .. 'c' end
                 if host() == nil and coroutine.wrap(host)() == nil then log = log .. 'h' end
                 if o[1] == 1 then error('done') end
             end
             for i = 1, 3 do setmetatable({i}, {__gc = gc}) end
             collectgarbage()
             assert(log == '3ych2ych1ych', log)
             assert(w() == 0 and host() == 0)",
        )
        .exec()
        .unwrap();

        lua.set_step_limit(Some(10000));
        let result = lua
            .load(
                "setmetatable({}, {__gc = function()
                     coroutine.wrap(function() while true do end end)()
                 end})
                 collectgarbage()",
            )
            .exec();
        assert!(matches!(result, Err(crate::Error::StepLimit)));
        lua.set_step_limit(None);
        lua.load("assert(host() == 0)").exec().unwrap();
    }

    #[test]
    fn waiting_stack_is_marked_in_place() {
        let lua = Lua::new();
        lua.load("local function f(n) if n==0 then coroutine.yield() return 1 end return 1+f(n-1) end co=coroutine.create(f) assert(coroutine.resume(co,500))").exec().unwrap();
        let mut vm = lua.inner.vm.borrow_mut();
        vm.heap.start_collection();
        let mut held = Vec::new();
        assert!(vm.mark_thread(1, &mut held) > 500);
        assert!(held.capacity() < 16);
    }

    #[test]
    fn concat_retries_before_and_between_callbacks() {
        for request in (1..16).rev() {
            let lua = Lua::new();
            let f=lua.load("local t=setmetatable({}, {__index=function(_,i) return 'a' end}) return table.concat(t, '-', 1, 4)").into_function().unwrap();
            f.call::<String>(()).unwrap();
            lua.inner.vm.borrow_mut().heap.mem.refuse = request;
            assert_eq!(f.call::<String>(()).unwrap(), "a-a-a-a");
        }
    }

    #[test]
    fn occasional_finalizers_leave_room_for_ordinary_garbage() {
        let lua = Lua::new();
        lua.load("live = {}; for i = 1, 20000 do live[i] = {i} end")
            .exec()
            .unwrap();
        let f = lua
            .load(
                "local mt = {__gc = function() end}
                 for i = 1, 100000 do
                     local t = {i}
                     if i % 1000 == 0 then setmetatable(t, mt) end
                 end",
            )
            .into_function()
            .unwrap();
        lua.gc_collect().unwrap();
        let before = lua.inner.vm.borrow().heap.epoch;
        f.call::<()>(()).unwrap();
        let cycles = lua.inner.vm.borrow().heap.epoch - before;
        assert!((1..=6).contains(&cycles), "{cycles} cycles");
    }

    #[test]
    fn full_collection_counts_ordinary_marking_too() {
        let lua = Lua::new();
        lua.load(
            "live = {}
             for i = 1, 10000 do live[i] = {i} end
             collectgarbage('stop')
             setmetatable({}, {__gc = function() end})",
        )
        .exec()
        .unwrap();
        lua.gc_collect().unwrap();
        let mut vm = lua.inner.vm.borrow_mut();
        let mem = &vm.heap.mem;
        assert!(mem.threshold > mem.used + mem.used / 2);
        assert!(mem.threshold < mem.used * 2);
        vm.heap.pause = 50;
        vm.collect();
        let mem = &vm.heap.mem;
        assert_eq!(mem.threshold, mem.used + (256 << 10));
    }

    #[test]
    fn a_memory_retry_leaves_finalizers_for_the_next_collection() {
        let lua = Lua::new();
        lua.load(
            "order = 0
             function register(n)
                 setmetatable({n}, {__gc = function(t) order = 10 * order + t[1] end})
             end
             register(1)
             register(2)",
        )
        .exec()
        .unwrap();
        assert!(lua.inner.vm.borrow_mut().emergency_collection(None));
        lua.load("register(3) collectgarbage()").exec().unwrap();
        assert_eq!(lua.globals().get::<i64>("order").unwrap(), 321);
    }

    #[test]
    fn callback_chain_costs_at_most_two_collections() {
        for host in [true, false] {
            let lua = Lua::new();
            let mut link = lua.create_function(|_, ()| Ok(())).unwrap();
            for _ in 0..16 {
                link = lua.create_function(move |_, ()| Ok(link.clone())).unwrap();
            }
            drop(link);
            let before = lua.inner.vm.borrow().heap.epoch;
            if host {
                lua.set_memory_limit(lua.used_memory()).unwrap();
                assert!(lua.create_string([0; 8192]).is_err());
            } else {
                assert!(lua.inner.vm.borrow_mut().emergency_collection(None));
            }
            assert_eq!(lua.inner.vm.borrow().heap.epoch - before, 2);
        }
    }

    fn inventory(lua: &Lua) {
        let vm = lua.inner.vm.borrow();
        let mut bytes = vm.resume_chain.capacity() * size_of::<u32>()
            + vm.stack.capacity() * size_of::<Value>()
            + vm.frames.capacity() * size_of::<Frame>()
            + vm.conts.capacity() * size_of::<Cont>()
            + vm.tbc.capacity() * size_of::<usize>()
            + vm.open_upvals.capacity() * size_of::<(usize, UpvalRef)>();
        for s in &vm.saved {
            bytes += s.stack.capacity() * size_of::<Value>()
                + s.frames.capacity() * size_of::<Frame>()
                + s.conts.capacity() * size_of::<Cont>()
                + s.tbc.capacity() * size_of::<usize>()
                + s.open_upvals.capacity() * size_of::<(usize, UpvalRef)>();
        }
        assert_eq!(vm.heap.mem.thread_bytes, bytes);
        bytes += (vm.unwinding.capacity()
            + vm.saved
                .iter()
                .map(|s| s.unwinding.capacity())
                .sum::<usize>())
            * size_of::<RtError>();
        bytes += vm.heap.inventory() + vm.ephemerons.bytes
            + vm.free_ids.capacity() * size_of::<u32>()
            + vm.info.capacity() * size_of::<crate::coro::Info>()
            + vm.saved.capacity() * size_of::<crate::coro::Saved>()
            + vm.roots.capacity() * size_of::<Option<Value>>()
            + vm.free_roots.capacity() * size_of::<u32>()
            // The globals handle has no slot.
            + (vm.roots.iter().flatten().count() + 1)
                * (size_of::<crate::api::Root>() + 2 * size_of::<usize>())
            + (vm.events.capacity() + vm.arith_events.capacity()) * size_of::<StrRef>()
            + vm.helpers.capacity() * size_of::<Option<Value>>()
            + vm.registry.capacity() * size_of::<Value>();
        for c in vm
            .conts
            .iter()
            .chain(vm.saved.iter().flat_map(|s| &s.conts))
        {
            bytes += c.owned();
        }
        assert_eq!(vm.heap.mem.total(), bytes);
    }

    #[test]
    fn growing_the_close_continuation_keeps_the_error_alive() {
        let lua = Lua::new();
        lua.load("obj = setmetatable({}, {__close = function() end})")
            .exec()
            .unwrap();
        let mut vm = lua.inner.vm.borrow_mut();
        let key = vm.new_string(b"obj").unwrap();
        let obj = vm.raw_get(vm.globals, key);
        vm.ensure_stack(WINDOW + 8).unwrap();
        vm.stack[0] = obj;
        vm.top = 1;
        vm.tbc.push(0);
        // As after trimming a suspended coroutine, the continuation
        // needs room. Refuse it once to collect during the push.
        let bytes = vm.conts.capacity() * size_of::<Cont>();
        vm.conts.shrink_to_fit();
        vm.heap.mem.release_thread(bytes);
        let error = vm.heap.new_table(0, 0).unwrap();
        vm.heap.mem.refuse = 1;
        vm.close_for_unwind(RtError::value(Value::Table(error)), Catcher::Protected)
            .unwrap();
        assert_eq!(vm.heap.mem.refuse, 0);
        vm.heap.table(error);
    }

    #[test]
    fn message_retries_after_collection() {
        let mut vm = Vm::new().unwrap();
        vm.heap.new_table(8192, 0).unwrap();
        vm.heap.mem.limit = vm.heap.mem.total();
        let Value::Str(s) = vm.error_value_of(&RtError::msg("x".repeat(512))) else {
            panic!()
        };
        assert_eq!(vm.heap.bytes(s).len(), 512);
    }

    #[test]
    fn thread_storage_matches_the_count() {
        let lua = Lua::new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::new()).unwrap();
        let check = lua
            .create_function(|lua, ()| {
                inventory(lua);
                Ok(())
            })
            .unwrap();
        lua.globals().set("check", check).unwrap();
        for script in [
            "('x'):gsub('x', function() check() return 'y' end)",
            "function deep(n)
                 if n == 0 then check() return end
                 deep(n-1)
             end
             deep(512)",
            "local function f(n)
                 if n == 0 then check() return end
                 assert(pcall(f, n-1))
             end
             f(512)",
            "local t = setmetatable({}, {__index = function(t, n)
                 if n == 0 then check() return 0 end
                 return 1 + t[n-1]
             end})
             assert(t[256] == 256)",
            "local function f(n)
                 local get = function() return n end
                 if n == 0 then check() coroutine.yield() return end
                 assert(coroutine.resume(coroutine.create(f), get()-1))
             end
             assert(coroutine.resume(coroutine.create(f), 24))",
            "local obj = setmetatable({}, {__close = function() end})
             function wait(n)
                 local x <close> = obj
                 local get = function() return x end
                 if n > 0 then wait(n-1) else check() coroutine.yield() end
                 assert(get() == x)
             end
             co = coroutine.create(wait)
             assert(coroutine.resume(co, 128))",
            "assert(coroutine.resume(co))
             co = coroutine.create(wait)
             assert(coroutine.resume(co, 128))
             assert(coroutine.close(co))",
            "co = coroutine.create(function()
                 local n = 1
                 local function get() return n end
                 coroutine.yield()
                 return get()
             end)
             assert(coroutine.resume(co))
             assert(coroutine.close(co))",
            "co = coroutine.create(wait)
             assert(coroutine.resume(co, 128))
             co = nil",
            "local t, mt = {}, {__mode = 'k'}
             for i = 1, 256 do t[i] = setmetatable({[t] = i}, mt) end
             collectgarbage()
             check()
             assert(t[256][t] == 256)",
            "local done = false
             setmetatable({}, {__gc = function() deep(256) done = true end})
             collectgarbage()
             assert(done)",
            "debug.sethook(function() deep(128) end, 'cr')
             assert(true)
             debug.sethook()",
            "local function fail(n)
                 if n == 0 then error('failed') end
                 fail(n-1)
             end
             assert(not xpcall(fail, function() deep(64) end, 256))",
        ] {
            lua.load(script).exec().unwrap();
            inventory(&lua);
            lua.gc_collect().unwrap();
            inventory(&lua);
        }
        assert!(lua.load("wait(128)").exec().is_err());
        inventory(&lua);
        lua.close().unwrap();
        inventory(&lua);
    }

    #[test]
    fn a_refused_continuation_leaves_neither_half_on_the_stack() {
        let mut vm = Vm::new().unwrap();
        vm.heap.mem.limit = vm.heap.mem.total();
        let err = vm
            .push_cont(0, 0, Ret::Discard, Cont::Pcall, 1)
            .unwrap_err();
        assert!(matches!(*err.0, Raised::Memory));
        assert_eq!((vm.frames.capacity(), vm.conts.capacity()), (0, 0));
    }

    /// A frame is plain data in a vector the hot loop pushes to: keep it
    /// small.
    #[test]
    fn a_frame_is_at_most_64_bytes() {
        assert!(
            size_of::<super::Frame>() <= 64,
            "{}",
            size_of::<super::Frame>()
        );
    }

    /// Every function that may fail returns its result in registers, not
    /// through memory: the error is one pointer.
    #[test]
    fn an_error_is_one_pointer() {
        assert_eq!(size_of::<super::RtError>(), size_of::<usize>());
        // And what it points to is small: one allocation of a few words.
        assert!(
            size_of::<super::Raised>() <= 32,
            "{}",
            size_of::<super::Raised>()
        );
        assert!(size_of::<Result<super::Next, super::RtError>>() <= 16);
        assert!(size_of::<Result<usize, super::RtError>>() <= 16);
        // A library function's result too.
        assert!(size_of::<Result<super::Flow, super::RtError>>() <= 16);
    }
}
