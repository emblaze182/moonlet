//! Debug hooks, as C Lua 5.4's (`debug.sethook`): a function called when
//! a function is called or returns, when a new line is about to run, or
//! every so many instructions.
//!
//! Each thread has its own (`Vm::hook` for the running one, `Saved::hook`
//! for the others), as each C Lua thread has; the function itself is in
//! the registry table, under `_HOOKKEY`, keyed by thread, as the C
//! library keeps it. While none is set, nothing here runs: Lua code runs
//! in the hot loop as ever. With one set, it runs in that loop's traced
//! copy (`run_lua::<true>`), which looks at each instruction first.
//!
//! A hook is an ordinary call, made on top of the function it is about,
//! so its frames are there to inspect (`getinfo`, `getlocal` at level 2):
//! `Ret::Hook` says what to do when it returns. Inside it no hook runs
//! and nothing yields, as in C Lua; a library function the hook is about
//! has a stand-in frame (`Cont::HookCall`, `Cont::HookRet`) meanwhile.

use crate::proto::{ABSOLUTE, Proto};
use crate::value::Value;
use crate::vm::{Called, Cont, Frame, Kind, MIN_NATIVE_STACK, Ret, RtError, Vm};

/// The events a hook asks for (C Lua's `LUA_MASK*`).
pub(crate) const MASK_CALL: u8 = 1;
pub(crate) const MASK_RET: u8 = 2;
pub(crate) const MASK_LINE: u8 = 4;
pub(crate) const MASK_COUNT: u8 = 8;

/// The events, numbered as C Lua's, which names them for the hook.
pub(crate) const EV_CALL: u8 = 0;
pub(crate) const EV_RET: u8 = 1;
pub(crate) const EV_LINE: u8 = 2;
pub(crate) const EV_COUNT: u8 = 3;
pub(crate) const EV_TAIL: u8 = 4;
/// No event.
pub(crate) const EV_NONE: u8 = u8::MAX;
const NAMES: [&[u8]; 5] = [b"call", b"return", b"line", b"count", b"tail call"];

/// A thread's hook settings and where its tracing is.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Hook {
    /// `MASK_*`; 0 when there is no hook.
    pub mask: u8,
    /// The instructions between two count events.
    pub base_count: i32,
    /// Instructions left until the next.
    pub count: i32,
    /// The last instruction a line was looked up for (C Lua's `oldpc`):
    /// a line event comes when the next is on another line, or not after
    /// it (a loop).
    pub oldpc: u32,
    /// Frame `redo - 1` runs its instruction again (after a hook, a
    /// `__close`, a retry); `stage` says what of its tracing is done: 1
    /// the count, 2 all of it.
    pub redo: u32,
    pub stage: u8,
    /// Frame `ret_done - 1` had its return hook called: its `Return`,
    /// which runs again, returns.
    pub ret_done: u32,
}

impl Hook {
    /// What a new thread gets from the one that makes it, as in C Lua:
    /// the mask and count (not the function: that is per thread).
    pub(crate) fn inherited(&self) -> Hook {
        Hook {
            mask: self.mask,
            base_count: self.base_count,
            count: self.base_count,
            ..Hook::default()
        }
    }

    /// Sets a hook (`lua_sethook`): none if the mask is empty.
    pub(crate) fn set(&mut self, mask: u8, count: i32) {
        self.mask = mask;
        self.base_count = count;
        self.count = count;
        if mask == 0 {
            self.redo = 0;
            self.ret_done = 0;
        }
    }

    /// The mask as `debug.gethook` writes it.
    pub(crate) fn mask_text(&self) -> Vec<u8> {
        let mut s = Vec::new();
        for (bit, c) in [(MASK_CALL, b'c'), (MASK_RET, b'r'), (MASK_LINE, b'l')] {
            if self.mask & bit != 0 {
                s.push(c);
            }
        }
        s
    }

    /// Before instruction `at` of a function with `lines` runs: the event
    /// due, if any (C Lua's `luaG_traceexec`). The count goes down on
    /// every instruction, the line is followed, whether or not a hook may
    /// run (`allow`).
    #[inline]
    pub(crate) fn trace(&mut self, proto: &Proto, at: usize, stage: u8, allow: bool) -> u8 {
        if self.mask & (MASK_LINE | MASK_COUNT) == 0 {
            return EV_NONE;
        }
        if stage == 0 {
            self.count = self.count.wrapping_sub(1);
            if self.count == 0 && self.mask & MASK_COUNT != 0 {
                self.count = self.base_count;
                if allow {
                    return EV_COUNT;
                }
            }
        }
        if self.mask & MASK_LINE == 0 {
            return EV_NONE;
        }
        // An `oldpc` from another function may be past this one's end.
        let old = if (self.oldpc as usize) < proto.code.len() {
            self.oldpc as usize
        } else {
            0
        };
        self.oldpc = at as u32;
        if !allow {
            return EV_NONE;
        }
        // Forward: the changes on the way, unless a whole line is among
        // them (one comes every `LINE_STEP` instructions at most).
        let changed = at <= old
            || match proto.lines.deltas.get(old + 1..=at) {
                Some(changes) if !changes.contains(&ABSOLUTE) => {
                    changes.iter().map(|&d| i32::from(d)).sum::<i32>() != 0
                }
                _ => proto.line_at(old) != proto.line_at(at),
            };
        if changed { EV_LINE } else { EV_NONE }
    }
}

/// Whether `v` can be called as a hook.
fn callable(v: Value) -> bool {
    matches!(v, Value::Closure(_) | Value::Native(_))
}

impl Vm {
    /// Whether a hook may run now: not inside one, nor in a finalizer.
    pub(crate) fn hooks_allowed(&self) -> bool {
        self.frames
            .last()
            .is_none_or(|f| f.guards.hooks == 0 && f.guards.finalizers == 0)
    }

    /// The table of hook functions by thread, `_HOOKKEY` in the registry.
    pub(crate) fn hook_table(&self) -> Option<crate::value::TableRef> {
        let key = self.heap.str_ref(b"_HOOKKEY")?;
        match self.raw_get(self.registry_table?, Value::Str(key)) {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }

    /// The running thread's hook function, as C Lua's `hookf` finds it:
    /// nil if there is none.
    fn hook_function(&self) -> Value {
        let thread = self.info.get(self.current as usize).and_then(|i| i.object);
        match (self.hook_table(), thread) {
            (Some(t), Some(o)) => self.raw_get(t, Value::Thread(o)),
            _ => Value::Nil,
        }
    }

    /// Calls the hook function `f` for `event` on top of the frame it is
    /// about (C Lua's `luaD_hook`): above that frame's registers, with no
    /// hook and no yield until it returns (`Ret::Hook`). `ftransfer` and
    /// `ntransfer` are what `getinfo`'s "r" gives meanwhile.
    fn call_hook(
        &mut self,
        f: Value,
        event: u8,
        line: Option<u32>,
        ftransfer: usize,
        ntransfer: usize,
    ) -> Result<Called, RtError> {
        let top = self.top;
        let at = match self.frames.last() {
            Some(Frame {
                kind: Kind::Lua { closure, .. },
                base,
                ..
            }) => top.max(base + self.heap.closure(*closure).proto.max_stack as usize),
            _ => top,
        };
        // What is run again counts from the top, or has called a hook
        // before: so this collects for itself.
        let name = NAMES.get(event as usize).copied().unwrap_or(b"?");
        let name = self.or_collect(None, move |vm| {
            vm.ensure_stack(at + 3 + MIN_NATIVE_STACK)?;
            vm.new_string(name)
        })?;
        self.stack[at] = f;
        self.stack[at + 1] = name;
        self.stack[at + 2] = line.map_or(Value::Nil, |l| Value::Int(i64::from(l)));
        self.top = at + 3;
        if let Some(frame) = self.frames.last_mut() {
            frame.guards.hooks = frame.guards.hooks.saturating_add(1);
            frame.guards.c_calls = frame.guards.c_calls.saturating_add(1);
        }
        let ret = Ret::Hook {
            top: top as u32,
            event,
            ftransfer: ftransfer as u32,
            ntransfer: ntransfer as u32,
        };
        // A native hook can resume a thread with hooks of its own. Run
        // it from the loop, like any native whose call hook is done.
        if matches!(f, Value::Native(_)) {
            self.charge_steps(1)?;
            self.push_cont(at, 0, ret, Cont::HookCall { nargs: 2 }, at + 3)?;
            return Ok(Called::Lua);
        }
        self.call_or_collect(at + 3, move |vm| vm.call_value(at, 2, 0, ret))
    }

    /// The hook for `event` returned (`Ret::Hook`), or there was none to
    /// call: the frame it was about goes on. A Lua frame runs its
    /// instruction again, with what its tracing did so far.
    #[cold]
    #[inline(never)]
    pub(crate) fn hook_returned(&mut self, event: u8, called: bool) {
        let mask = self.hook.mask;
        let fi = self.frames.len();
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        if called {
            frame.guards.hooks = frame.guards.hooks.saturating_sub(1);
            frame.guards.c_calls = frame.guards.c_calls.saturating_sub(1);
        }
        if !matches!(frame.kind, Kind::Lua { .. }) {
            return;
        }
        frame.pc = frame.pc.saturating_sub(1);
        if mask == 0 {
            return;
        }
        let stage = match event {
            EV_COUNT => 1,
            EV_LINE | EV_RET => 2,
            _ => return,
        };
        self.hook.redo = fi as u32;
        self.hook.stage = stage;
        if event == EV_RET {
            self.hook.ret_done = fi as u32;
        }
    }

    /// Instruction `at` of the frame on top is to run again (after a
    /// `__close` or a retry): its tracing is done.
    pub(crate) fn hook_redo(&mut self) {
        self.hook.redo = self.frames.len() as u32;
        self.hook.stage = 2;
    }

    /// The traced loop found `event` due before the instruction the frame
    /// on top is at (its `pc` is past it): the hook runs.
    pub(crate) fn trace_hook(&mut self, event: u8) -> Result<Called, RtError> {
        let line = match self.frames.last() {
            Some(Frame {
                kind: Kind::Lua { closure, .. },
                pc,
                ..
            }) if event == EV_LINE => Some(
                self.heap
                    .closure(*closure)
                    .proto
                    .line_at(pc.saturating_sub(1)),
            ),
            _ => None,
        };
        let f = self.hook_function();
        if !callable(f) {
            self.hook_returned(event, false);
            return Ok(Called::Done);
        }
        self.call_hook(f, event, line, 0, 0)
    }

    /// A Lua function starts (its frame is on top, at instruction `at`,
    /// its first, or past a vararg function's `VarargPrep`): the call
    /// hook, if one is set (C Lua's `luaD_hookcall`). `Called::Lua` when
    /// there is no other call.
    pub(crate) fn hook_entry(&mut self, tail: bool, at: usize) -> Result<Called, RtError> {
        // The next instruction's line is a new one (C Lua's `oldpc`, which
        // its VARARGPREP sets to 1).
        self.hook.oldpc = at as u32;
        if self.hook.mask & MASK_CALL == 0 || !self.hooks_allowed() {
            return Ok(Called::Lua);
        }
        let f = self.hook_function();
        if !callable(f) {
            return Ok(Called::Lua);
        }
        let nparams = match self.frames.last_mut() {
            Some(Frame {
                kind: Kind::Lua { closure, .. },
                pc,
                ..
            }) => {
                // As C Lua: its position is its first instruction's.
                *pc = at + 1;
                self.heap.closure(*closure).proto.nparams as usize
            }
            _ => return Ok(Called::Lua),
        };
        let event = if tail { EV_TAIL } else { EV_CALL };
        Ok(match self.call_hook(f, event, None, 1, nparams)? {
            Called::Done => Called::Lua,
            c => c,
        })
    }

    /// The Lua function on top returns `n` values from `src` (its frame's
    /// `pc` past the `Return`): the return hook, unless it was called
    /// already. `None`: return now.
    pub(crate) fn hook_lua_return(
        &mut self,
        src: usize,
        n: usize,
    ) -> Result<Option<Called>, RtError> {
        let fi = self.frames.len() as u32;
        // A finalizer can return while the interrupted return waits.
        if !self.hooks_allowed()
            || std::mem::take(&mut self.hook.ret_done) == fi
            || self.hook.mask & MASK_RET == 0
        {
            return Ok(None);
        }
        let f = self.hook_function();
        if !callable(f) {
            return Ok(None);
        }
        let base = self.frames.last().map_or(0, |f| f.base);
        Ok(Some(self.call_hook(f, EV_RET, None, src + 1 - base, n)?))
    }

    /// A library function is about to be called: its call hook, on a
    /// stand-in frame, if one is set. `None`: call it now.
    pub(crate) fn hook_native_call(
        &mut self,
        func: usize,
        nargs: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<Option<Called>, RtError> {
        if !self.hooks_allowed() {
            return Ok(None);
        }
        let f = self.hook_function();
        if !callable(f) {
            return Ok(None);
        }
        self.top = func + 1 + nargs;
        self.push_cont(func, nres, ret, Cont::HookCall { nargs }, func + 1 + nargs)?;
        Ok(Some(match self.call_hook(f, EV_CALL, None, 1, nargs)? {
            Called::Done => Called::Lua,
            c => c,
        }))
    }

    /// A library function returns `n` values from `src` to `func` while a
    /// hook is set: the return hook first, on a stand-in frame, if it asks
    /// for returns (C Lua's `rethook`).
    #[cold]
    #[inline(never)]
    pub(crate) fn native_return_hooked(
        &mut self,
        func: usize,
        src: usize,
        n: usize,
        nres: i32,
        ret: Ret,
    ) -> Result<Called, RtError> {
        if self.hook.mask & MASK_RET != 0 && self.hooks_allowed() {
            let f = self.hook_function();
            if callable(f) {
                if src != func + 1 {
                    self.stack.copy_within(src..src + n, func + 1);
                }
                self.top = func + 1 + n;
                self.push_cont(func, nres, ret, Cont::HookRet { n }, func + 1 + n)?;
                return Ok(match self.call_hook(f, EV_RET, None, 1, n)? {
                    Called::Done => Called::Lua,
                    c => c,
                });
            }
        }
        self.rethook();
        self.finish_call(func, src, n, nres, ret);
        Ok(Called::Done)
    }

    /// A return into the Lua frame now on top (C Lua's `rethook`): its
    /// tracing goes on from the instruction that called.
    #[cold]
    #[inline(never)]
    pub(crate) fn rethook(&mut self) {
        if let Some(Frame {
            kind: Kind::Lua { .. },
            pc,
            ..
        }) = self.frames.last()
        {
            self.hook.oldpc = pc.saturating_sub(1) as u32;
        }
    }
}
