//! Coroutines (manual §2.6, §6.2). A thread is a stack and its frames. The
//! running one lives in the VM itself; the others are kept here, by id,
//! and `resume` and `yield` swap them. Nothing recurses on the Rust stack,
//! so a yield works from anywhere Lua code runs, across `pcall`,
//! metamethods and iterators.

use crate::heap::{MemoryError, Upval};
use crate::value::*;
use crate::vm::{Args, Cont, Flow, Frame, Kind, MAX_HOST_DEPTH, Raised, Request, Ret, RtError, Vm};

/// How far coroutines may resume each other, as C Lua's C stack limit.
const MAX_RESUME_DEPTH: usize = MAX_HOST_DEPTH as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Created, not started: its function is at slot 1.
    Fresh,
    Suspended,
    Running,
    /// It resumed another and waits for it.
    Normal,
    /// A pausable call the host runs, between two slices of steps: only
    /// the host goes on with it (`Call::resume`).
    Paused,
    Dead,
}

/// What a thread that is not running keeps.
#[derive(Default)]
pub(crate) struct Saved {
    pub stack: Vec<Value>,
    pub frames: Vec<Frame>,
    pub top: usize,
    pub conts: Vec<Cont>,
    pub open_upvals: Vec<(usize, UpvalRef)>,
    pub tbc: Vec<usize>,
    pub unwinding: Vec<RtError>,
    pub concat_pending: Option<(usize, usize, usize)>,
    pub hook: crate::hook::Hook,
}

impl Saved {
    fn stack_bytes(&self) -> usize {
        self.stack.capacity() * size_of::<Value>()
            + self.frames.capacity() * size_of::<Frame>()
            + self.conts.capacity() * size_of::<Cont>()
            + self.tbc.capacity() * size_of::<usize>()
            + self.open_upvals.capacity() * size_of::<(usize, UpvalRef)>()
    }
}

/// What a thread's number takes: in use while the thread lives, room for
/// the next one after it, as an object's slot.
const HOME: usize = size_of::<Info>() + size_of::<Saved>() + size_of::<u32>();

/// What every thread has, running or not.
pub(crate) struct Info {
    pub status: Status,
    /// Its coroutine object (the main thread's too).
    pub object: Option<ThreadRef>,
    /// The error that killed it, for `coroutine.close` and the host.
    pub error: Option<Value>,
    /// While `coroutine.close` (or a `wrap` function after an error)
    /// closes its to-be-closed variables: how many of its frames are left,
    /// which catch nothing.
    pub closing: Option<usize>,
    /// Where its state is in `Vm::saved` (empty while it runs). Its own
    /// for good: an id used again keeps it.
    pub home: u32,
    /// End of the Lua window to restore after a collection.
    pub restore: u32,
}

impl Vm {
    /// What thread `id` keeps while it is not running (empty for the
    /// running one).
    pub(crate) fn saved(&self, id: u32) -> Option<&Saved> {
        self.saved.get(self.info.get(id as usize)?.home as usize)
    }

    pub(crate) fn saved_mut(&mut self, id: u32) -> Option<&mut Saved> {
        self.saved
            .get_mut(self.info.get(id as usize)?.home as usize)
    }

    /// Makes thread `id` the running one: its state and the running one's
    /// change places, and so do their places in `saved`.
    pub(crate) fn switch_to(&mut self, id: u32) {
        let me = self.current as usize;
        let (Some(here), Some(there)) = (
            self.info.get(me).map(|i| i.home),
            self.info.get(id as usize).map(|i| i.home),
        ) else {
            return;
        };
        let Some(next) = self.saved.get_mut(there as usize) else {
            return;
        };
        std::mem::swap(&mut self.stack, &mut next.stack);
        std::mem::swap(&mut self.frames, &mut next.frames);
        std::mem::swap(&mut self.top, &mut next.top);
        std::mem::swap(&mut self.conts, &mut next.conts);
        std::mem::swap(&mut self.open_upvals, &mut next.open_upvals);
        std::mem::swap(&mut self.tbc, &mut next.tbc);
        std::mem::swap(&mut self.unwinding, &mut next.unwinding);
        std::mem::swap(&mut self.concat_pending, &mut next.concat_pending);
        std::mem::swap(&mut self.hook, &mut next.hook);
        self.info[me].home = there;
        let info = &mut self.info[id as usize];
        info.home = here;
        info.status = Status::Running;
        info.restore = 0;
        self.current = id;
    }

    /// The value of an upvalue, on whichever thread it lives.
    pub(crate) fn upval_value(&self, u: UpvalRef) -> Value {
        match self.heap.upval(u) {
            Upval::Closed(v) => *v,
            Upval::Open { thread, slot } => {
                if *thread == self.current {
                    self.stack[*slot as usize]
                } else {
                    self.saved(*thread)
                        .and_then(|s| s.stack.get(*slot as usize).copied())
                        .unwrap_or(Value::Nil)
                }
            }
        }
    }

    pub(crate) fn set_upval_value(&mut self, u: UpvalRef, v: Value) {
        let current = self.current;
        match self.heap.upval_mut(u) {
            Upval::Closed(c) => {
                *c = v;
                self.heap.barrier_upval(u, v);
            }
            Upval::Open { thread, slot } => {
                let (thread, slot) = (*thread, *slot as usize);
                if thread == current {
                    self.stack[slot] = v;
                } else if let Some(x) = self.saved_mut(thread).and_then(|s| s.stack.get_mut(slot)) {
                    *x = v;
                }
            }
        }
    }

    /// A new coroutine for `f`.
    pub(crate) fn new_coroutine(&mut self, f: Value) -> Result<ThreadRef, MemoryError> {
        let id = match self.free_ids.pop() {
            Some(id) => id,
            None => {
                // Every id has a home and space to return to on sweep.
                if self.info.len() == self.info.capacity() {
                    let more = self.info.len().max(4);
                    self.heap.mem.reserve(more * HOME)?;
                    self.free_ids.reserve_exact(self.info.len() + more - 1);
                    self.info.reserve_exact(more);
                    self.saved.reserve_exact(more);
                }
                self.info.push(Info {
                    status: Status::Dead,
                    object: None,
                    error: None,
                    closing: None,
                    restore: 0,
                    home: self.saved.len() as u32,
                });
                self.saved.push(Saved::default());
                (self.info.len() - 1) as u32
            }
        };
        let object = match self.heap.new_thread(id) {
            Ok(object) => object,
            Err(e) => {
                self.free_ids.push(id);
                return Err(e);
            }
        };
        self.heap.mem.take(HOME);
        // Slot 0 below its base frame, its function at slot 1: all it
        // holds until it first runs, when its stack grows once (see
        // `do_resume`).
        let bytes = 2 * size_of::<Value>();
        self.heap.mem.charge_thread(bytes)?;
        let mut frames = Vec::new();
        if let Err(e) = self.heap.mem.push_frame(
            &mut frames,
            Frame {
                func: 0,
                base: 0,
                pc: 0,
                nres: -1,
                guards: Default::default(),
                ret: Ret::Values,
                kind: Kind::CoBase,
            },
        ) {
            self.heap.mem.release_thread(bytes);
            return Err(e);
        }
        let stack = vec![Value::Nil, f];
        let hook = self.hook.inherited();
        if let Some(s) = self.saved_mut(id) {
            // New and recycled homes are both empty.
            s.stack = stack;
            s.frames = frames;
            s.top = 2;
            s.hook = hook;
        }
        let info = &mut self.info[id as usize];
        info.status = Status::Fresh;
        info.restore = (2 + crate::vm::WINDOW) as u32;
        info.object = Some(object);
        info.error = None;
        info.closing = None;
        Ok(object)
    }

    pub(crate) fn status_of(&self, co: ThreadRef) -> Status {
        let id = self.heap.thread(co).id;
        if id == self.current {
            return Status::Running;
        }
        self.info
            .get(id as usize)
            .map_or(Status::Dead, |i| i.status)
    }

    /// Why `co` cannot be resumed, if it cannot.
    fn cannot_resume(&self, co: ThreadRef) -> Option<&'static str> {
        match self.status_of(co) {
            Status::Fresh | Status::Suspended => None,
            Status::Paused if self.resuming_call == Some(self.heap.thread(co).id) => None,
            Status::Dead => Some("cannot resume dead coroutine"),
            Status::Running | Status::Normal | Status::Paused => {
                Some("cannot resume non-suspended coroutine")
            }
        }
    }

    /// Both resume and close must have room to return before switching.
    #[inline]
    fn push_resumer(
        &mut self,
        func: usize,
        nres: i32,
        ret: Ret,
        cont: Cont,
    ) -> Result<(), RtError> {
        if self.resume_chain.len() == self.resume_chain.capacity() {
            let more = self
                .heap
                .mem
                .grow_thread(self.resume_chain.len(), size_of::<u32>())?;
            self.resume_chain.reserve_exact(more);
        }
        self.push_cont(func, nres, ret, cont, func + 1)?;
        self.info[self.current as usize].status = Status::Normal;
        self.resume_chain.push(self.current);
        Ok(())
    }

    fn cancel_resume(&mut self) {
        self.frames.pop();
        self.heap.mem.pop_cont(&mut self.conts);
        self.resume_chain.pop();
        self.info[self.current as usize].status = Status::Running;
    }

    /// Resumes `co` with the `n` arguments from `base` on, the call of
    /// `resume` (or a `wrap` function) at `func` waiting in a continuation
    /// frame. `Some`: the coroutine runs now (how its first call went, or
    /// its `yield` returned). `None`: it could not, and the results are in
    /// place as `false, message`.
    /// A trimmed coroutine gets its room back before the switch, as the
    /// resumer's own allocation (`room_back`): short of memory, `resume`
    /// returns `false` and the memory error (a `wrap` function raises it),
    /// and the coroutine waits as it was, nothing in it having run.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn do_resume(
        &mut self,
        co: ThreadRef,
        base: usize,
        n: usize,
        func: usize,
        nres: i32,
        ret: Ret,
        wrap: bool,
    ) -> Result<Option<crate::vm::Called>, RtError> {
        let refusal = if self.resume_chain.len() >= MAX_RESUME_DEPTH {
            Some("C stack overflow")
        } else {
            self.cannot_resume(co)
        };
        if let Some(msg) = refusal {
            if wrap {
                return Err(self.rt_msg(msg));
            }
            let m = self.new_string(msg.as_bytes())?;
            return self.refuse(func, m, nres, ret);
        }
        let id = self.heap.thread(co).id;
        // Pushing the continuation can itself collect and trim the target.
        let then = if wrap { Cont::Wrap } else { Cont::Resume };
        self.push_resumer(func, nres, ret, then)?;
        let info = &self.info[id as usize];
        let fresh = info.status == Status::Fresh;
        let paused = info.status == Status::Paused;
        let home = info.home as usize;
        let s = &self.saved[home];
        let at = match s.frames.last().map(|f| &f.kind) {
            Some(Kind::Cont { at }) => *at as usize,
            _ if fresh => 2,
            _ => 0,
        };
        let need = (at + n + crate::vm::MIN_NATIVE_STACK).max(info.restore as usize);
        if need > s.stack.len()
            && let Err(e) = self.room_back(id, need, base + n)
        {
            self.cancel_resume();
            if wrap {
                return Err(e);
            }
            let m = self.memory_value();
            return self.refuse(func, m, nres, ret);
        }
        let me = self.current;
        self.switch_to(id);
        if paused {
            // It goes on where its slice ended; nothing to deliver.
            return Ok(Some(crate::vm::Called::Lua));
        }

        self.take_values(me, base, n, at);
        self.top = at + n;
        if fresh {
            return Ok(Some(self.call_requested(1)?));
        }
        Ok(Some(self.finish_switch()?))
    }

    /// `resume` at `func` returns `false, message`: the coroutine was not
    /// resumed.
    fn refuse(
        &mut self,
        func: usize,
        message: Value,
        nres: i32,
        ret: Ret,
    ) -> Result<Option<crate::vm::Called>, RtError> {
        self.ensure_stack(func + 3)?;
        self.stack[func + 1] = Value::Bool(false);
        self.stack[func + 2] = message;
        Ok(match self.native_return(func, func + 1, 2, nres, ret)? {
            crate::vm::Called::Done => None,
            c => Some(c),
        })
    }

    /// Copies `n` values from `base` on the stack of thread `from`, which
    /// is not running, to `to` on the running one's (which has the room).
    fn take_values(&mut self, from: u32, base: usize, n: usize, to: usize) {
        if n == 0 {
            return;
        }
        let src = match self.info.get(from as usize) {
            Some(i) => self
                .saved
                .get(i.home as usize)
                .and_then(|s| s.stack.get(base..base + n)),
            None => None,
        };
        if let (Some(src), Some(dst)) = (src, self.stack.get_mut(to..to + n)) {
            for (d, s) in dst.iter_mut().zip(src) {
                *d = *s;
            }
        }
    }

    /// The thread just switched to waits in `resume`, a `wrap` function or
    /// `yield`, with what that gets in place. When its results go to its
    /// caller as values, as nearly always, the call returns now, as C Lua
    /// returns it, and the loop goes straight on in the Lua function that
    /// made it; otherwise the continuation returns it, from `run`.
    fn finish_switch(&mut self) -> Result<crate::vm::Called, RtError> {
        use crate::vm::Called;
        let Some(&Frame {
            kind: Kind::Cont { at },
            func,
            nres,
            ret: Ret::Values,
            ..
        }) = self.frames.last()
        else {
            return Ok(Called::Lua);
        };
        let at = at as usize;
        let Some(n) = self.top.checked_sub(at) else {
            return Ok(Called::Lua);
        };
        // A `wrap` function's results are those after `true`.
        let (src, n) = match self.conts.last() {
            Some(Cont::Resume | Cont::Yield) => (at, n),
            Some(Cont::Wrap) => (at + 1, n.saturating_sub(1)),
            _ => return Ok(Called::Lua),
        };
        self.frames.pop();
        self.heap.mem.pop_cont(&mut self.conts);
        Ok(match self.native_return(func, src, n, nres, Ret::Values)? {
            Called::Host => Called::Host,
            Called::Lua | Called::Done => Called::Lua,
        })
    }

    /// Back to the thread that resumed the running one, with `first`
    /// (true or false) and `values` for its `resume`.
    pub(crate) fn back_to_resumer(
        &mut self,
        first: Value,
        values: &[Value],
    ) -> Result<(), RtError> {
        let at = self.switch_back()?;
        if self.room_for_results(at, values.len())? {
            self.stack[at] = first;
            for (i, v) in values.iter().enumerate() {
                self.stack[at + 1 + i] = *v;
            }
            self.top = at + 1 + values.len();
        }
        Ok(())
    }

    /// Back to the thread that resumed the running one: where its
    /// `resume` takes the results.
    fn switch_back(&mut self) -> Result<usize, RtError> {
        let Some(resumer) = self.resume_chain.pop() else {
            return Err(RtError::msg("moonlet: no thread to return to".into()));
        };
        self.switch_to(resumer);
        Ok(match self.frames.last() {
            Some(Frame {
                kind: Kind::Cont { at },
                ..
            }) => *at as usize,
            _ => self.top,
        })
    }

    /// Room at `at` for a resume's `n` results and the boolean before
    /// them. Not with more than the stack takes: as C Lua, `resume`
    /// returns false and a message (`false`: they are in place), and a
    /// `wrap` function raises it.
    fn room_for_results(&mut self, at: usize, n: usize) -> Result<bool, RtError> {
        let needed = at + n + 1 + crate::vm::MIN_NATIVE_STACK;
        if self.stack_fits(needed) {
            // The results are safe from the collector meanwhile: on the
            // stack of the thread they come from, or in its `Info::error`.
            self.or_collect(None, move |vm| vm.ensure_stack(needed))?;
            return Ok(true);
        }
        const MSG: &str = "too many results to resume";
        if matches!(self.conts.last(), Some(Cont::Wrap)) {
            return Err(RtError::msg(MSG.into()));
        }
        let m = self.new_string(MSG.as_bytes())?;
        self.ensure_stack(at + 2 + crate::vm::MIN_NATIVE_STACK)?;
        self.stack[at] = Value::Bool(false);
        self.stack[at + 1] = m;
        self.top = at + 2;
        Ok(false)
    }

    /// `yield`: the call at `func` waits in a continuation frame for the
    /// next resume; the `n` values from `base` on go to the resumer.
    pub(crate) fn do_yield(
        &mut self,
        base: usize,
        n: usize,
        func: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<crate::vm::Called, RtError> {
        crate::cov::hit_str("coroutine: yield");
        if self.current == 0 {
            // Raised in `yield`, a library function: no position, as in C Lua.
            return Err(RtError::msg(
                "attempt to yield from outside a coroutine".into(),
            ));
        }
        if !self.yieldable() {
            return Err(RtError::msg(
                "attempt to yield across a C-call boundary".into(),
            ));
        }
        self.push_cont(func, nres, ret, Cont::Yield, func + 1)?;
        let me = self.current;
        self.info[me as usize].status = Status::Suspended;
        let at = self.switch_back()?;
        if self.room_for_results(at, n)? {
            self.stack[at] = Value::Bool(true);
            self.take_values(me, base, n, at + 1);
            self.top = at + 1 + n;
        }
        self.finish_switch()
    }

    /// Whether the running thread may yield: a coroutine with no host call
    /// in between.
    pub(crate) fn yieldable(&self) -> bool {
        self.current != 0
            && self
                .info
                .get(self.current as usize)
                .is_some_and(|i| i.closing.is_none())
            && self.frames.last().is_some_and(|f| f.guards.yieldable())
    }

    /// The running coroutine's function returned: it is dead, and its
    /// results go to its resumer.
    pub(crate) fn coroutine_done(&mut self) -> Result<(), RtError> {
        let n = self.top.max(1) - 1;
        let me = self.current;
        self.info[me as usize].status = Status::Dead;
        self.close_all_upvals();
        // Its results go straight from its stack to the resumer's.
        let at = self.switch_back()?;
        if self.room_for_results(at, n)? {
            self.stack[at] = Value::Bool(true);
            self.take_values(me, 1, n, at + 1);
            self.top = at + 1 + n;
        }
        self.release_thread_stack(me);
        Ok(())
    }

    /// The running coroutine ends with an error, or is done being closed.
    /// `Ok(None)`: its resumer goes on (`resume` returns `false, error`,
    /// `close` its result); `Ok(Some(e))`: keep unwinding with `e`, in the
    /// resumer (for `wrap`, a string error gets the position of the call)
    /// or, when a `wrap` function closes it first, in the coroutine.
    /// `raised_by`: the library function that raised the error, if one
    /// did, which stays on top of its frames.
    pub(crate) fn coroutine_failed(
        &mut self,
        e: RtError,
        raised_by: Option<NativeRef>,
    ) -> Result<Option<RtError>, RtError> {
        let me = self.current;
        if matches!(*e.0, Raised::Steps) {
            // Out of steps: nothing more runs, not even `__close`.
            self.info[me as usize].status = Status::Dead;
            self.info[me as usize].closing = None;
            self.close_all_upvals();
            self.unwinding.clear();
            self.back_to_resumer(Value::Bool(false), &[Value::Nil])?;
            self.release_thread_stack(me);
            return Ok(Some(RtError::steps()));
        }
        if self.info[me as usize].closing.is_some() {
            // Its variables are closed: the coroutine is done for good.
            let ok = matches!(*e.0, Raised::Closing);
            let value = self.error_value(e);
            let info = &mut self.info[me as usize];
            info.closing = None;
            info.status = Status::Dead;
            // The collector finds it there until the resumer has it.
            info.error = Some(value);
            self.close_all_upvals();
            self.unwinding.clear();
            let values: &[Value] = if ok { &[] } else { &[value] };
            let given = self.back_to_resumer(Value::Bool(ok), values);
            self.info[me as usize].error = None;
            self.release_thread_stack(me);
            return given.map(|()| self.wrap_error(value));
        }
        // An error nothing in it caught: it dies as it is, its frames kept
        // as C Lua keeps them, to look at (`debug.traceback(co)`) and for
        // `coroutine.close` to close its variables with the error.
        let value = self.error_value(e);
        self.info[me as usize].status = Status::Dead;
        self.info[me as usize].error = Some(value);
        let wrapped = self.resumer_waits_in_wrap();
        if wrapped && !self.tbc.is_empty() {
            // A `wrap` function closes the coroutine, then raises the
            // error (or one from a `__close`).
            self.info[me as usize].closing = Some(self.frames.len());
            return Ok(Some(RtError::value(value)));
        }
        if let Some(n) = raised_by {
            self.keep_raiser(n);
        }
        if self.tbc.is_empty() {
            self.close_all_upvals();
        }
        self.back_to_resumer(Value::Bool(false), &[value])?;
        if wrapped {
            // Nothing to close: the `wrap` function raises the error.
            self.release_thread_stack(me);
        }
        Ok(self.wrap_error(value))
    }

    /// On top of a dead coroutine's frames, the library function whose
    /// error killed it, as in C Lua. Only to look at: without the room
    /// for it, it is left out.
    fn keep_raiser(&mut self, n: NativeRef) {
        let at = self.live_top(None);
        if self
            .ensure_stack(at + 1 + crate::vm::MIN_NATIVE_STACK)
            .is_err()
        {
            return;
        }
        self.stack[at] = Value::Native(n);
        self.top = at + 1;
        let _ = self.push_cont(at, 0, Ret::Discard, Cont::Raised, at + 1);
    }

    /// Whether the thread that resumed the running one did so through a
    /// `wrap` function.
    fn resumer_waits_in_wrap(&self) -> bool {
        let Some(&resumer) = self.resume_chain.last() else {
            return false;
        };
        self.saved(resumer)
            .is_some_and(|s| matches!(s.conts.last(), Some(Cont::Wrap)))
    }

    /// Back in the resumer: if a `wrap` function waits there, the error
    /// goes on in it, a string with the position of the call.
    fn wrap_error(&mut self, value: Value) -> Option<RtError> {
        if !matches!(self.conts.last(), Some(Cont::Wrap)) {
            return None;
        }
        if self.heap.raw_eq(value, self.memory_value()) {
            return Some(RtError::memory());
        }
        Some(match value {
            Value::Str(s) => {
                let Some(at) = self.caller_position_below_cont() else {
                    return Some(RtError::value(value));
                };
                let msg = self.heap.str(s).held();
                let mut bytes = crate::heap::Bytes::default();
                match bytes
                    .append(self, at.as_bytes())
                    .and_then(|_| bytes.append(self, &msg))
                {
                    Ok(()) => RtError(Box::new(Raised::Formatted(Box::new(bytes)))),
                    Err(e) => e,
                }
            }
            other => RtError::value(other),
        })
    }

    /// "chunk:line: " of the Lua code that called the library function now
    /// waiting on top.
    fn caller_position_below_cont(&self) -> Option<String> {
        let below = self.frames.len().checked_sub(2)?;
        let frame = &self.frames[below];
        let proto = match frame.kind {
            Kind::Lua { closure, .. } => &self.heap.closure(closure).proto,
            _ => return None,
        };
        Some(format!(
            "{}:{}: ",
            proto.chunk.source,
            proto.line_at(frame.pc.saturating_sub(1))
        ))
    }

    fn close_all_upvals(&mut self) {
        while let Some((slot, u)) = self.open_upvals.pop() {
            let v = self.stack.get(slot).copied().unwrap_or(Value::Nil);
            *self.heap.upval_mut(u) = Upval::Closed(v);
            self.heap.barrier_upval(u, v);
        }
        self.tbc.clear();
    }

    /// A dead thread's stack is not needed any more.
    fn release_thread_stack(&mut self, id: u32) {
        if let Some(s) = self.saved_mut(id) {
            let bytes = s.stack_bytes();
            let mut conts = std::mem::take(&mut s.conts);
            let unwinding = s.unwinding.capacity() * size_of::<RtError>();
            // Its hook stays, as C Lua's does (`debug.gethook`).
            *s = Saved {
                hook: s.hook,
                ..Saved::default()
            };
            self.heap.mem.release_thread(bytes);
            self.heap.mem.release(unwinding);
            while !conts.is_empty() {
                self.heap.mem.pop_cont(&mut conts);
            }
        }
    }

    /// At the end of a collection's marking, as C Lua does: each thread
    /// that waits gives back the stack and frame space it does not use,
    /// the register window of its innermost Lua function above all, and
    /// the room its innermost frame keeps for work. The running one keeps
    /// its own (`Vm::shrink`). A coroutine gets its room back before it is
    /// resumed (`room_back`); a resumer as the values it is given are put
    /// in place (`room_for_results`) and as its Lua frame is entered.
    /// An error coming back into a resumer finds its room; nothing is
    /// grown on that way. So a thread that waits for the coroutine it
    /// resumed keeps the room that way needs: memory
    /// short there would raise an error past the `pcall` meant to catch
    /// the first, or leave it no room for its values.
    /// Only the threads marking reached: the others are freed by the
    /// sweep that follows.
    pub(crate) fn shrink_waiting(&mut self) {
        for id in 0..self.info.len() {
            let info = &self.info[id];
            let reached = info
                .object
                .is_some_and(|o| self.heap.gc.is_marked(Value::Thread(o)));
            if id == self.current as usize || !reached {
                continue;
            }
            let home = info.home as usize;
            let Some(s) = self.saved.get(home) else {
                continue;
            };
            let len = s.stack.len();
            // An error can unwind straight to a catcher below the waiting
            // call. Keep its pair and every fixed result window, including
            // nil padding, without making the spare slots GC roots.
            let resumer = info.status == Status::Normal;
            let mut returns = s.top;
            if resumer {
                let at = match s.frames.last().map(|f| &f.kind) {
                    Some(Kind::Cont { at }) => *at as usize,
                    _ => s.top,
                };
                returns = returns.max(at + 2 + crate::vm::MIN_NATIVE_STACK);
            }
            let mut window = 0;
            let mut conts = s.conts.iter();
            for (i, frame) in s.frames.iter().enumerate() {
                returns = returns.max(frame.func + frame.nres.max(0) as usize);
                if matches!(frame.kind, Kind::Lua { .. }) {
                    window = frame.base + crate::vm::WINDOW;
                    continue;
                }
                if !matches!(frame.kind, Kind::Cont { .. }) {
                    continue;
                }
                match conts.next() {
                    Some(
                        Cont::Pcall
                        | Cont::Xpcall { .. }
                        | Cont::Lib(crate::stdlib::LibCont::Load(_)),
                    ) => {}
                    Some(Cont::Resume) if resumer => {}
                    _ => continue,
                }
                returns = returns.max(frame.base + 2);
                if resumer && i > 0 {
                    // A catch can return directly to its caller.
                    let caller = &s.frames[i - 1];
                    returns = returns.max(match caller.kind {
                        Kind::Lua { .. } => window,
                        Kind::Cont { at } => {
                            (at as usize).max(caller.base) + crate::vm::MIN_NATIVE_STACK
                        }
                        Kind::Boundary => caller.base + crate::vm::MIN_NATIVE_STACK,
                        Kind::CoBase => 2,
                    });
                }
            }
            // Only a resumer can receive an error without first getting
            // its stack back. Other threads restore the closer's room on
            // resume or close, even after several collections.
            if !s.tbc.is_empty() {
                let close = crate::vm::close_top(&s.tbc).min(len);
                if resumer {
                    returns = returns.max(close);
                } else {
                    window = window.max(close).max(info.restore as usize);
                }
            }
            let keep = match s.frames.last() {
                Some(last) => match last.kind {
                    Kind::Lua {
                        closure, nvarargs, ..
                    } => {
                        // A tail call can pause before VarargPrep moves
                        // arguments that extend past the registers.
                        let args = if last.pc == 0 { nvarargs as usize } else { 0 };
                        let registers = self.heap.closure(closure).proto.max_stack as usize;
                        last.base + args.max(registers)
                    }
                    Kind::Cont { at } => (at as usize).max(last.base),
                    Kind::Boundary => last.base,
                    Kind::CoBase => 2,
                },
                None => 0,
            }
            .max(returns)
            .min(len);
            let closing = usize::from(!s.tbc.is_empty() && (resumer || keep >= window));
            let frames = s.frames.len() + 2 * closing;
            if len <= keep + crate::vm::MIN_NATIVE_STACK && s.frames.capacity() <= frames {
                continue;
            }
            let Some(s) = self.saved.get_mut(home) else {
                continue;
            };
            if matches!(
                info.status,
                Status::Suspended | Status::Paused | Status::Dead
            ) {
                self.info[id].restore = window as u32;
            }
            let before = s.stack_bytes();
            // Into a block of its own, and the old one freed whole: shrunk
            // in place, the old block's rest would be a hole too small for
            // the next coroutine's window, and the process would grow with
            // every coroutine though the count did not.
            if keep * size_of::<Value>() > self.heap.mem.limit.saturating_sub(self.heap.mem.total())
            {
                s.stack.truncate(keep);
                s.stack.shrink_to_fit();
            } else {
                s.stack = s.stack[..keep].to_vec();
            }
            s.frames.shrink_to(frames);
            s.conts.shrink_to(s.conts.len() + closing);
            s.open_upvals.shrink_to_fit();
            s.tbc.shrink_to_fit();
            let after = s.stack_bytes();
            self.heap.mem.release_thread(before - after);
        }
    }

    /// A coroutine the collector trimmed while it waited gets back, before
    /// it runs, the room its frames had: its innermost Lua function's
    /// window, which every return and every catch below it fits in. The
    /// stack grows as the running one's does, swapped in for it meanwhile
    /// (no collection comes in between: `or_collect` collects only after a
    /// try, with the stacks back in place).
    #[cold]
    fn room_back(&mut self, id: u32, need: usize, end: usize) -> Result<(), RtError> {
        self.or_collect(Some(end), move |vm| {
            let info = &vm.info[id as usize];
            let home = info.home as usize;
            let need = need.max(info.restore as usize);
            // The stack length tells the next attempt whether the
            // restore succeeded, so grow it last.
            let s = &mut vm.saved[home];
            if !s.tbc.is_empty() {
                vm.heap
                    .mem
                    .grow_frames(&mut s.frames, Some(&mut s.conts), 2)?;
            }
            std::mem::swap(&mut vm.stack, &mut vm.saved[home].stack);
            let grown = vm.ensure_stack(need);
            std::mem::swap(&mut vm.stack, &mut vm.saved[home].stack);
            grown
        })
    }

    /// After a sweep: frees the threads whose objects were collected.
    pub(crate) fn free_collected_threads(&mut self) {
        while let Some(id) = self.heap.thread_queue.pop() {
            if id == 0 || id == self.current || self.resume_chain.contains(&id) {
                continue;
            }
            self.release_thread_stack(id);
            if let Some(s) = self.saved_mut(id) {
                s.hook = Default::default();
            }
            if let Some(info) = self.info.get_mut(id as usize) {
                info.status = Status::Dead;
                info.object = None;
                info.error = None;
                info.closing = None;
            }
            self.free_ids.push(id);
            self.heap.mem.give_back(HOME);
        }
    }

    /// `coroutine.close` called at `func`. A coroutine with to-be-closed
    /// variables pending is switched to, and closes them as it unwinds (its
    /// own frames catching nothing); `close` then gets `true`, or `false`
    /// and the error, the way `resume` gets its results.
    pub(crate) fn do_close(
        &mut self,
        co: ThreadRef,
        func: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<crate::vm::Called, RtError> {
        let id = self.heap.thread(co).id;
        match self.status_of(co) {
            Status::Running => return Err(self.rt_msg("cannot close a running coroutine")),
            Status::Normal => return Err(self.rt_msg("cannot close a normal coroutine")),
            _ => {}
        }
        // Room for both results first: once the coroutine has given up its
        // error, nothing may fail.
        self.ensure_stack(func + 3 + crate::vm::MIN_NATIVE_STACK)?;
        let pending = self.saved(id).is_some_and(|s| !s.tbc.is_empty());
        let results: Vec<Value> = if !pending {
            match self.close_coroutine(co)? {
                None => vec![Value::Bool(true)],
                Some(error) => vec![Value::Bool(false), error],
            }
        } else if self.resume_chain.len() >= MAX_RESUME_DEPTH {
            vec![Value::Bool(false), self.new_string(b"C stack overflow")?]
        } else {
            let dead = self.info[id as usize].status == Status::Dead;
            let value = self.info[id as usize].error.unwrap_or(Value::Nil);
            self.push_resumer(func, nres, ret, Cont::Resume)?;
            let info = &self.info[id as usize];
            let need = info.restore as usize;
            if need > self.saved[info.home as usize].stack.len()
                && let Err(e) = self.room_back(id, need, func + 2)
            {
                self.cancel_resume();
                return Err(e);
            }
            self.switch_to(id);
            let floor = self.frames.len();
            let info = &mut self.info[id as usize];
            info.closing = Some(floor);
            info.error = None;
            return Err(if dead {
                RtError::value(value)
            } else {
                RtError::closing()
            });
        };
        for (i, v) in results.iter().enumerate() {
            self.stack[func + 1 + i] = *v;
        }
        self.native_return(func, func + 1, results.len(), nres, ret)
    }

    /// `coroutine.close` with nothing to run: a suspended or dead coroutine
    /// is closed; its open upvalues are closed with it.
    pub(crate) fn close_coroutine(&mut self, co: ThreadRef) -> Result<Option<Value>, RtError> {
        let id = self.heap.thread(co).id;
        match self.status_of(co) {
            Status::Running => return Err(self.rt_msg("cannot close a running coroutine")),
            Status::Normal => return Err(self.rt_msg("cannot close a normal coroutine")),
            _ => {}
        }
        while let Some((slot, u)) = self.saved_mut(id).and_then(|s| s.open_upvals.pop()) {
            let v = self
                .saved(id)
                .and_then(|s| s.stack.get(slot).copied())
                .unwrap_or(Value::Nil);
            *self.heap.upval_mut(u) = Upval::Closed(v);
            self.heap.barrier_upval(u, v);
        }
        self.release_thread_stack(id);
        let error = self.info[id as usize].error.take();
        self.info[id as usize].status = Status::Dead;
        Ok(error)
    }
}

// ---- the coroutine library ----

fn check_co(vm: &Vm, a: &Args, i: usize) -> Result<ThreadRef, RtError> {
    match vm.arg(a, i) {
        Value::Thread(t) => Ok(t),
        _ => Err(vm.type_error(a, i, "thread")),
    }
}

pub(crate) fn create(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let f = vm.arg(&a, 0);
    if !f.is_function() {
        return Err(vm.type_error(&a, 0, "function"));
    }
    let co = vm.new_coroutine(f)?;
    vm.ret(&a, &[Value::Thread(co)])
}

pub(crate) fn resume(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let co = check_co(vm, &a, 0)?;
    Ok(vm.ask(Request::Resume {
        co,
        base: a.base + 1,
        n: a.n.saturating_sub(1),
        wrap: false,
    }))
}

pub(crate) fn wrap(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let f = vm.arg(&a, 0);
    if !f.is_function() {
        return Err(vm.type_error(&a, 0, "function"));
    }
    let co = vm.new_coroutine(f)?;
    let n = vm.heap.new_native(crate::heap::Native {
        kind: crate::heap::NativeKind::Builtin(wrapped),
        upvals: Box::new([Value::Thread(co)]),
        // C Lua's wrap function keeps its coroutine as its one upvalue.
        shown: 1,
        // No global name: messages and tracebacks name it as it is called.
        name: std::borrow::Cow::Borrowed("?"),
    })?;
    vm.ret(&a, &[Value::Native(n)])
}

pub(crate) fn wrapped(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let Some(Value::Thread(co)) = vm.heap.native(a.func).upvals.first().copied() else {
        return Err(vm.rt_msg("cannot resume dead coroutine"));
    };
    Ok(vm.ask(Request::Resume {
        co,
        base: a.base,
        n: a.n,
        wrap: true,
    }))
}

pub(crate) fn yield_(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    Ok(vm.ask(Request::Yield {
        base: a.base,
        n: a.n,
    }))
}

pub(crate) fn status(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let co = check_co(vm, &a, 0)?;
    let name: &[u8] = match vm.status_of(co) {
        Status::Running => b"running",
        // Active, but not running: as a coroutine that resumed another.
        Status::Normal | Status::Paused => b"normal",
        Status::Fresh | Status::Suspended => b"suspended",
        Status::Dead => b"dead",
    };
    let s = vm.new_string(name)?;
    vm.ret(&a, &[s])
}

pub(crate) fn running(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let me = vm.current;
    let object = vm
        .info
        .get(me as usize)
        .and_then(|i| i.object)
        .map_or(Value::Nil, Value::Thread);
    vm.ret(&a, &[object, Value::Bool(me == 0)])
}

pub(crate) fn isyieldable(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let yes = match vm.arg(&a, 0) {
        Value::Nil if a.n == 0 => vm.yieldable(),
        Value::Nil => return Err(vm.type_error(&a, 0, "thread")),
        Value::Thread(co) => {
            let id = vm.heap.thread(co).id;
            id == vm.current && vm.yieldable()
                || (id != 0 && id != vm.current && vm.status_of(co) != Status::Dead)
        }
        _ => return Err(vm.type_error(&a, 0, "thread")),
    };
    vm.ret(&a, &[Value::Bool(yes)])
}

pub(crate) fn close(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let co = check_co(vm, &a, 0)?;
    Ok(vm.ask(Request::Close { co }))
}
