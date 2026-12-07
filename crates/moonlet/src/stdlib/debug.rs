//! The debug library, as C Lua's: a library the host chooses to
//! load (`StdLib::DEBUG`, off by default), since it reaches into other
//! functions' locals, upvalues and metatables, which a sandbox must not
//! allow. All of C Lua's but the interactive `debug.debug`.

use super::new_lib;
use crate::value::*;
use crate::vm::{Args, Builtin, Flow, RtError, Vm};

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    let funcs: Vec<(&'static str, Builtin)> = vec![
        ("traceback", traceback),
        ("getinfo", inspect::getinfo),
        ("upvalueid", inspect::upvalueid),
        ("getupvalue", inspect::getupvalue),
        ("setupvalue", inspect::setupvalue),
        ("upvaluejoin", inspect::upvaluejoin),
        ("getmetatable", getmetatable),
        ("getregistry", getregistry),
        ("getlocal", inspect::getlocal),
        ("setlocal", inspect::setlocal),
        ("sethook", inspect::sethook),
        ("gethook", inspect::gethook),
        ("getuservalue", getuservalue),
        ("setuservalue", setuservalue),
        ("setmetatable", setmetatable),
    ];
    new_lib(vm, "debug", &funcs)?;
    Ok(())
}

/// `debug.traceback([thread,] [message [, level]])`: of the running
/// thread from level 1 (0 is `traceback` itself), or of a coroutine from
/// its innermost function (0).
fn traceback(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let (co, arg) = match vm.arg(&a, 0) {
        Value::Thread(t) => {
            let id = vm.heap.thread(t).id;
            ((id != vm.current).then_some(id), 1)
        }
        _ => (None, 0),
    };
    let msg = vm.arg(&a, arg);
    if !matches!(
        msg,
        Value::Nil | Value::Str(_) | Value::Int(_) | Value::Float(_)
    ) {
        return vm.ret(&a, &[msg]);
    }
    let level = vm.opt_int(&a, arg + 1, if arg == 0 { 1 } else { 0 })?;
    let mut out = match msg {
        Value::Nil => Vec::new(),
        v => {
            let mut text = vm.tostring_basic(v).unwrap_or_default();
            text.push(b'\n');
            text
        }
    };
    let level = usize::try_from(level).unwrap_or(usize::MAX);
    // A traceback looks at every frame of the thread.
    let depth = inspect::depth(vm, co);
    vm.charge_frames(depth, depth)?;
    let text = match co {
        // Level 0 of the running thread is this function.
        None if level == 0 => {
            let name = vm.heap.native(a.func).name.clone();
            let tb = vm.traceback(1);
            match tb.split_once('\n') {
                Some((head, rest)) => format!("{head}\n\t[C]: in function '{name}'\n{rest}"),
                None => format!("{tb}\n\t[C]: in function '{name}'"),
            }
        }
        None => vm.traceback(level),
        Some(id) => match vm.saved(id) {
            Some(s) => vm.traceback_of(&s.frames, &s.conts, &s.stack, level.saturating_add(1)),
            None => "stack traceback:".to_string(),
        },
    };
    out.extend_from_slice(&crate::text::to_bytes(&text));
    let s = vm.new_string(&out)?;
    vm.ret(&a, &[s])
}

/// `debug.getuservalue(u [, n])`: moonlet has no userdata, so, as C Lua
/// for any other value, fail.
fn getuservalue(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    vm.opt_int(&a, 1, 1)?;
    vm.ret(&a, &[Value::Nil])
}

/// `debug.setuservalue(udata, value [, n])`: moonlet has no userdata, so,
/// as C Lua for any other value, "userdata expected".
fn setuservalue(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    vm.opt_int(&a, 2, 1)?;
    Err(vm.type_error(&a, 0, "userdata"))
}

/// `debug.getregistry()`: the registry table (see `Vm::registry_table`),
/// with the main thread at 1 once it has an object.
fn getregistry(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let Some(registry) = vm.registry_table else {
        return vm.ret(&a, &[Value::Nil]);
    };
    if vm.raw_get(registry, Value::Int(1)).is_nil() {
        if let Some(main) = vm.info.first().and_then(|i| i.object) {
            vm.raw_set(registry, Value::Int(1), Value::Thread(main))?;
        }
    }
    vm.ret(&a, &[Value::Table(registry)])
}

/// `debug.getmetatable(value)`: its metatable, `__metatable` or not.
fn getmetatable(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.check_any(&a, 0)?;
    let mt = vm.metatable(v).map_or(Value::Nil, Value::Table);
    vm.ret(&a, &[mt])
}

/// `debug.setmetatable(value, table)`: the metatable of a table, or of
/// all values of another type (nil, booleans, numbers, strings, functions,
/// threads), protected or not; returns the value.
fn setmetatable(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let mt = match vm.arg(&a, 1) {
        Value::Nil if a.n >= 2 => None,
        Value::Table(m) => Some(m),
        _ => return Err(vm.type_error(&a, 1, "nil or table")),
    };
    let v = vm.arg(&a, 0);
    vm.set_metatable(v, mt);
    vm.ret(&a, &[v])
}

/// What `getinfo` and the other functions find out about functions and
/// stack levels.
mod inspect {
    use super::super::set_field;
    use crate::hook::{Hook, MASK_CALL, MASK_COUNT, MASK_LINE, MASK_RET};
    use crate::proto::{Op, Proto, VarInfo};
    use crate::value::*;
    use crate::vm::{Args, Cont, Flow, Frame, Kind, Ret, RtError, Vm, meta_event};
    use std::rc::Rc;

    /// What is reported about one function.
    struct Info {
        func: Value,
        /// A Lua function's prototype; `None` for one of the host's or a
        /// library's (C Lua's "C" functions).
        proto: Option<Rc<Proto>>,
        nups: usize,
        currentline: i64,
        /// The name its caller gave it, and the kind of name.
        name: Option<(Vec<u8>, &'static str)>,
        /// Reached by a tail call (its caller is gone, so it has no name).
        tail: bool,
        /// In a call or return hook about it: where its arguments or
        /// results are, as locals, and how many (getinfo's "r").
        transfer: (u32, u32),
    }

    /// A function's upvalues as the debug library sees them, as C Lua's:
    /// a Lua function's, and as many of a native's as C Lua's function has.
    /// The library functions moonlet writes in Lua (chunk `=[C]`) stand in
    /// for C functions with none.
    enum Upvalues {
        Lua(ClosureRef),
        Native(NativeRef, usize),
        None,
    }

    fn upvalues(vm: &Vm, f: Value) -> Upvalues {
        match f {
            Value::Closure(c) if &*vm.heap.closure(c).proto.chunkname != "=[C]" => Upvalues::Lua(c),
            Value::Native(n) => Upvalues::Native(n, vm.heap.native(n).shown as usize),
            _ => Upvalues::None,
        }
    }

    /// Upvalue `n` (from 1) of `f`: its index, if there is one.
    fn upvalue_index(vm: &Vm, f: Value, n: i64) -> Option<usize> {
        let i = usize::try_from(n).ok()?.checked_sub(1)?;
        let count = match upvalues(vm, f) {
            Upvalues::Lua(c) => vm.heap.closure(c).upvals.len(),
            Upvalues::Native(_, shown) => shown,
            Upvalues::None => 0,
        };
        (i < count).then_some(i)
    }

    /// Its name and value: a Lua function's as the compiler named it, a
    /// native's with an empty name, as C Lua's.
    fn upvalue(vm: &Vm, f: Value, i: usize) -> Option<(Vec<u8>, Value)> {
        match upvalues(vm, f) {
            Upvalues::Lua(c) => {
                let cl = vm.heap.closure(c);
                let u = *cl.upvals.get(i)?;
                let name = cl
                    .proto
                    .upvals
                    .get(i)
                    .map_or(b"(no name)".to_vec(), |d| d.name.to_vec());
                Some((name, vm.upval_value(u)))
            }
            Upvalues::Native(n, _) => Some((Vec::new(), *vm.heap.native(n).upvals.get(i)?)),
            Upvalues::None => None,
        }
    }

    /// The function argument at `i`, as C Lua's `luaL_checktype`.
    fn check_function(vm: &Vm, a: &Args, i: usize) -> Result<Value, RtError> {
        match vm.arg(a, i) {
            f @ (Value::Closure(_) | Value::Native(_)) => Ok(f),
            _ => Err(vm.type_error(a, i, "function")),
        }
    }

    /// `debug.getupvalue(f, up)`: its name and value, or nothing.
    pub(super) fn getupvalue(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let n = vm.check_int(&a, 1)?;
        let f = check_function(vm, &a, 0)?;
        let Some((name, v)) = upvalue_index(vm, f, n).and_then(|i| upvalue(vm, f, i)) else {
            return Ok(Flow::Return(0));
        };
        let name = vm.new_string(&name)?;
        vm.ret(&a, &[name, v])
    }

    /// `debug.setupvalue(f, up, value)`: its name, or nothing.
    pub(super) fn setupvalue(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let v = vm.check_any(&a, 2)?;
        let n = vm.check_int(&a, 1)?;
        let f = check_function(vm, &a, 0)?;
        let Some(i) = upvalue_index(vm, f, n) else {
            return Ok(Flow::Return(0));
        };
        let Some((name, _)) = upvalue(vm, f, i) else {
            return Ok(Flow::Return(0));
        };
        match upvalues(vm, f) {
            Upvalues::Lua(c) => {
                if let Some(&u) = vm.heap.closure(c).upvals.get(i) {
                    vm.set_upval_value(u, v);
                }
            }
            Upvalues::Native(nr, _) => {
                if let Some(slot) = vm.heap.native_mut(nr).upvals.get_mut(i) {
                    *slot = v;
                }
                vm.heap.barrier_stored(v, None);
            }
            Upvalues::None => {}
        }
        let name = vm.new_string(&name)?;
        vm.ret(&a, &[name])
    }

    /// C Lua's `checkupval`: the index an integer, the function a function,
    /// and (when `must` is set) the upvalue one it has.
    fn check_upvalue(
        vm: &Vm,
        a: &Args,
        argf: usize,
        argn: usize,
        must: bool,
    ) -> Result<Option<usize>, RtError> {
        let n = vm.check_int(a, argn)?;
        let f = check_function(vm, a, argf)?;
        let i = upvalue_index(vm, f, n);
        if must && i.is_none() {
            return Err(vm.arg_error(a, argn, "invalid upvalue index"));
        }
        Ok(i)
    }

    /// `debug.upvalueid(f, n)`: an identity of the upvalue, equal for
    /// functions that share it (C Lua gives a light userdata, moonlet an
    /// integer, which compares the same way); fail if there is none.
    pub(super) fn upvalueid(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let Some(i) = check_upvalue(vm, &a, 0, 1, false)? else {
            return vm.ret(&a, &[Value::Nil]);
        };
        let id = match upvalues(vm, vm.arg(&a, 0)) {
            Upvalues::Lua(c) => vm
                .heap
                .closure(c)
                .upvals
                .get(i)
                .map(|u| (i64::from(u.generation) << 32) | i64::from(u.idx)),
            // A native's own slot: told apart from the others by a high bit.
            Upvalues::Native(n, _) => Some(
                (1 << 62)
                    | ((i64::from(n.generation) & 0x3fff) << 48)
                    | (i64::from(n.idx) << 16)
                    | (i as i64 & 0xffff),
            ),
            Upvalues::None => None,
        };
        vm.ret(&a, &[id.map_or(Value::Nil, Value::Int)])
    }

    /// `debug.upvaluejoin(f1, n1, f2, n2)`: upvalue `n1` of the Lua function
    /// `f1` becomes upvalue `n2` of `f2`.
    pub(super) fn upvaluejoin(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let i1 = check_upvalue(vm, &a, 0, 1, true)?.unwrap_or(0);
        let i2 = check_upvalue(vm, &a, 2, 3, true)?.unwrap_or(0);
        let (Upvalues::Lua(c1), f2) = (upvalues(vm, vm.arg(&a, 0)), vm.arg(&a, 2)) else {
            return Err(vm.arg_error(&a, 0, "Lua function expected"));
        };
        let Upvalues::Lua(c2) = upvalues(vm, f2) else {
            return Err(vm.arg_error(&a, 2, "Lua function expected"));
        };
        let Some(&u) = vm.heap.closure(c2).upvals.get(i2) else {
            return Ok(Flow::Return(0));
        };
        let mut ups = vm.heap.closure(c1).upvals.to_vec();
        if let Some(slot) = ups.get_mut(i1) {
            *slot = u;
        }
        vm.heap.closure_mut(c1).upvals = ups.into();
        vm.heap.barrier_stored(Value::Nil, Some(u));
        Ok(Flow::Return(0))
    }

    /// The thread `getlocal` and the like are about: another coroutine
    /// when the first argument is one, and the index of what follows.
    fn thread_arg(vm: &Vm, a: &Args) -> (Option<u32>, usize) {
        match vm.arg(a, 0) {
            Value::Thread(t) => {
                let id = vm.heap.thread(t).id;
                ((id != vm.current).then_some(id), 1)
            }
            _ => (None, 0),
        }
    }

    /// Local `n` at stack `level` (as C Lua's `luaG_findlocal`): its name
    /// and stack slot, if it has one; Err if there is no such level.
    fn find_local(
        vm: &Vm,
        co: Option<u32>,
        level: i64,
        n: i64,
        a: &Args,
    ) -> Result<Option<(Vec<u8>, usize)>, ()> {
        let (frames, top) = match co {
            None => (&vm.frames[..], vm.top),
            Some(id) => {
                let s = vm.saved(id).ok_or(())?;
                (&s.frames[..], s.top)
            }
        };
        let level = usize::try_from(level).map_err(|_| ())?;
        // Level 0 of the running thread is this function: its arguments.
        let k = match (co, level) {
            (None, 0) => {
                let i = usize::try_from(n).ok().filter(|&i| i >= 1 && i <= a.n);
                return Ok(i.map(|i| (b"(C temporary)".to_vec(), a.base + i - 1)));
            }
            (None, l) => l - 1,
            (Some(_), l) => l,
        };
        // Innermost first; nothing from the bottom of a coroutine down.
        let mut list = (0..frames.len())
            .rev()
            .take_while(|&i| !matches!(frames[i].kind, Kind::CoBase));
        let inner = if k == 0 { None } else { list.nth(k - 1) };
        let fi = list.next().ok_or(())?;
        let frame = &frames[fi];
        // What the level may name stops at the function it calls (this
        // one, for the innermost level of the running thread).
        let limit = match (inner, co) {
            (Some(i), _) => frames[i].func,
            (None, None) => a.base.saturating_sub(1),
            (None, Some(_)) => top,
        };
        let base = frame.base;
        let slot = |i: usize| base + i - 1;
        let in_frame = |i: i64| i >= 1 && (i as usize) <= limit.saturating_sub(base);
        let proto = match frame.kind {
            Kind::Lua { closure, .. } => Some(vm.heap.closure(closure).proto.clone()),
            _ => None,
        }
        // The libraries' own Lua code stands in for C functions.
        .filter(|p| &*p.chunkname != "=[C]");
        let Some(proto) = proto else {
            return Ok(in_frame(n).then(|| (b"(C temporary)".to_vec(), slot(n as usize))));
        };
        if n < 0 {
            // A vararg: they lie below the frame's registers.
            let Kind::Lua { nvarargs, .. } = frame.kind else {
                return Ok(None);
            };
            let (i, nv) = (n.unsigned_abs() as usize, nvarargs as usize);
            return Ok((proto.vararg && i <= nv).then(|| (b"(vararg)".to_vec(), base - nv + i - 1)));
        }
        if let Some(name) = proto.local_name(n as usize, frame.pc.saturating_sub(1)) {
            return Ok(Some((name.to_vec(), slot(n as usize))));
        }
        Ok(in_frame(n).then(|| (b"(temporary)".to_vec(), slot(n as usize))))
    }

    /// A slot of the running thread's stack, or of coroutine `co`'s.
    fn stack_slot(vm: &mut Vm, co: Option<u32>, slot: usize) -> Option<&mut Value> {
        match co {
            None => vm.stack.get_mut(slot),
            Some(id) => vm.saved_mut(id)?.stack.get_mut(slot),
        }
    }

    /// `debug.getlocal([thread,] f, local)`: the name and value of a local
    /// at a stack level, or a function's parameter's name.
    pub(super) fn getlocal(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let (co, arg) = thread_arg(vm, &a);
        let n = vm.check_int(&a, arg + 1)?;
        if let f @ (Value::Closure(_) | Value::Native(_)) = vm.arg(&a, arg) {
            // A function: the names of its parameters, active at its start.
            let name = match f {
                Value::Closure(c) => {
                    let p = &vm.heap.closure(c).proto;
                    usize::try_from(n)
                        .ok()
                        .filter(|_| &*p.chunkname != "=[C]")
                        .and_then(|n| p.local_name(n, 0))
                        .map(|s| s.to_vec())
                }
                _ => None,
            };
            let name = match name {
                Some(s) => vm.new_string(&s)?,
                None => Value::Nil,
            };
            return vm.ret(&a, &[name]);
        }
        let level = vm.check_int(&a, arg)?;
        charge_level(vm, co, level)?;
        let Ok(found) = find_local(vm, co, level, n, &a) else {
            return Err(vm.arg_error(&a, arg, "level out of range"));
        };
        let Some((name, slot)) = found else {
            return vm.ret(&a, &[Value::Nil]);
        };
        let v = stack_slot(vm, co, slot).map_or(Value::Nil, |v| *v);
        let name = vm.new_string(&name)?;
        vm.ret(&a, &[name, v])
    }

    /// `debug.setlocal([thread,] level, local, value)`: the local's name,
    /// or nil if there is none.
    pub(super) fn setlocal(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let (co, arg) = thread_arg(vm, &a);
        let level = vm.check_int(&a, arg)?;
        let n = vm.check_int(&a, arg + 1)?;
        charge_level(vm, co, level)?;
        let Ok(found) = find_local(vm, co, level, n, &a) else {
            return Err(vm.arg_error(&a, arg, "level out of range"));
        };
        let v = vm.check_any(&a, arg + 2)?;
        let Some((name, slot)) = found else {
            return vm.ret(&a, &[Value::Nil]);
        };
        if let Some(s) = stack_slot(vm, co, slot) {
            *s = v;
        }
        let name = vm.new_string(&name)?;
        vm.ret(&a, &[name])
    }

    /// The frames of the running thread, or of coroutine `co`.
    pub(super) fn depth(vm: &Vm, co: Option<u32>) -> usize {
        match co {
            None => vm.frames.len(),
            Some(id) => vm.saved(id).map_or(0, |s| s.frames.len()),
        }
    }

    /// Charges finding stack `level`: the frames down to it.
    fn charge_level(vm: &mut Vm, co: Option<u32>, level: i64) -> Result<(), RtError> {
        let walk = usize::try_from(level).unwrap_or(0);
        vm.charge_frames(walk, depth(vm, co))
    }

    /// The hook settings of the running thread, or of coroutine `co`.
    fn hook_of(vm: &mut Vm, co: Option<u32>) -> Option<&mut Hook> {
        match co {
            None => Some(&mut vm.hook),
            Some(id) => Some(&mut vm.saved_mut(id)?.hook),
        }
    }

    /// The thread object of the running thread, or of coroutine `co`.
    fn thread_object(vm: &Vm, co: Option<u32>) -> Value {
        let id = co.unwrap_or(vm.current) as usize;
        vm.info
            .get(id)
            .and_then(|i| i.object)
            .map_or(Value::Nil, Value::Thread)
    }

    /// `debug.sethook([thread,] hook, mask [, count])`, as C Lua's: the
    /// function goes in the registry's `_HOOKKEY` table (weak keys) under
    /// the thread; no function, or an empty mask, takes the hook away.
    pub(super) fn sethook(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let (co, arg) = thread_arg(vm, &a);
        let (func, mask, count) = if vm.arg(&a, arg).is_nil() {
            (Value::Nil, 0, 0)
        } else {
            let smask = vm.check_str(&a, arg + 1)?;
            let func = check_function(vm, &a, arg)?;
            // An `int` in C Lua.
            let count = vm.opt_int(&a, arg + 2, 0)? as i32;
            // To the first zero byte, as C Lua's `strchr` sees it.
            let smask: Vec<u8> = smask.iter().copied().take_while(|&c| c != 0).collect();
            let mut mask = 0;
            for (c, bit) in [(b'c', MASK_CALL), (b'r', MASK_RET), (b'l', MASK_LINE)] {
                if smask.contains(&c) {
                    mask |= bit;
                }
            }
            if count > 0 {
                mask |= MASK_COUNT;
            }
            (func, mask, count)
        };
        let table = match vm.hook_table()? {
            Some(t) => t,
            None => {
                let Some(registry) = vm.registry_table else {
                    return Ok(Flow::Return(0));
                };
                let t = vm.heap.new_table(0, 1)?;
                let mode = vm.new_string(b"__mode")?;
                let k = vm.new_string(b"k")?;
                vm.raw_set(t, mode, k)?;
                vm.set_metatable(Value::Table(t), Some(t));
                let key = vm.new_string(b"_HOOKKEY")?;
                vm.raw_set(registry, key, Value::Table(t))?;
                t
            }
        };
        let thread = thread_object(vm, co);
        if !thread.is_nil() {
            vm.raw_set(table, thread, func)?;
        }
        let mask = if func.is_nil() { 0 } else { mask };
        if let Some(h) = hook_of(vm, co) {
            h.set(mask, count);
        }
        Ok(Flow::Return(0))
    }

    /// `debug.gethook([thread])`: the hook function, mask and count; nil
    /// when there is no hook.
    pub(super) fn gethook(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let (co, _) = thread_arg(vm, &a);
        let Some(hook) = hook_of(vm, co).map(|h| *h) else {
            return vm.ret(&a, &[Value::Nil]);
        };
        if hook.mask == 0 {
            return vm.ret(&a, &[Value::Nil]);
        }
        let thread = thread_object(vm, co);
        let func = match vm.hook_table()? {
            Some(t) if !thread.is_nil() => vm.raw_get(t, thread),
            _ => Value::Nil,
        };
        let mask = vm.new_string(&hook.mask_text())?;
        vm.ret(&a, &[func, mask, Value::Int(i64::from(hook.base_count))])
    }

    /// `debug.getinfo([thread,] f [, what])`, as in C Lua 5.4, read-only.
    pub(super) fn getinfo(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
        let (co, arg) = match vm.arg(&a, 0) {
            Value::Thread(t) => (Some(vm.heap.thread(t).id), 1),
            _ => (None, 0),
        };
        let co = co.filter(|&id| id != vm.current);
        let what = match vm.opt_str(&a, arg + 1)? {
            Some(w) => w.to_vec(),
            None => b"flnSrtu".to_vec(),
        };
        if what.first() == Some(&b'>') {
            return Err(vm.arg_error(&a, arg + 1, "invalid option '>'"));
        }
        let info = match vm.arg(&a, arg) {
            f @ (Value::Closure(_) | Value::Native(_)) => function(vm, f),
            _ => {
                let level = vm.check_int(&a, arg)?;
                // Finding the level looks at the frames down to it.
                let walk = usize::try_from(level).unwrap_or(0);
                vm.charge_frames(walk, depth(vm, co))?;
                match usize::try_from(level)
                    .ok()
                    .and_then(|l| at_level(vm, co, l, &a))
                {
                    Some(info) => info,
                    None => return vm.ret(&a, &[Value::Nil]),
                }
            }
        };
        if what.iter().any(|c| !b"SlnrutfL".contains(c)) {
            return Err(vm.arg_error(&a, arg + 1, "invalid option"));
        }
        let t = vm.heap.new_table(0, 16)?;
        let int = |n: i64| Value::Int(n);
        let c_like = info.proto.is_none();
        if what.contains(&b'S') {
            let (source, short, defined, last, kind) = match &info.proto {
                Some(p) => (
                    p.chunkname.to_string(),
                    p.source.to_string(),
                    i64::from(p.line_defined),
                    i64::from(p.last_line),
                    if p.line_defined == 0 { "main" } else { "Lua" },
                ),
                None => ("=[C]".into(), "[C]".into(), -1, -1, "C"),
            };
            let source = vm.new_string(&crate::text::to_bytes(&source))?;
            set_field(vm, t, "source", source)?;
            let short = vm.new_string(&crate::text::to_bytes(&short))?;
            set_field(vm, t, "short_src", short)?;
            set_field(vm, t, "linedefined", int(defined))?;
            set_field(vm, t, "lastlinedefined", int(last))?;
            let kind = vm.new_string(kind.as_bytes())?;
            set_field(vm, t, "what", kind)?;
        }
        if what.contains(&b'l') {
            set_field(vm, t, "currentline", int(info.currentline))?;
        }
        if what.contains(&b'u') {
            set_field(vm, t, "nups", int(info.nups as i64))?;
            let (nparams, vararg) = match &info.proto {
                Some(p) => (i64::from(p.nparams), p.vararg),
                None => (0, true),
            };
            set_field(vm, t, "nparams", int(nparams))?;
            set_field(vm, t, "isvararg", Value::Bool(vararg))?;
        }
        if what.contains(&b'n') {
            let (name, namewhat) = match &info.name {
                Some((n, w)) => (vm.new_string(n)?, *w),
                None => (Value::Nil, ""),
            };
            set_field(vm, t, "name", name)?;
            let namewhat = vm.new_string(namewhat.as_bytes())?;
            set_field(vm, t, "namewhat", namewhat)?;
        }
        if what.contains(&b'r') {
            set_field(vm, t, "ftransfer", int(i64::from(info.transfer.0)))?;
            set_field(vm, t, "ntransfer", int(i64::from(info.transfer.1)))?;
        }
        if what.contains(&b't') {
            set_field(vm, t, "istailcall", Value::Bool(info.tail))?;
        }
        if what.contains(&b'L') && !c_like {
            if let Some(p) = &info.proto {
                let lines = vm.heap.new_table(0, p.lines.len())?;
                // Not a vararg function's `VarargPrep`, as C Lua's
                // `collectvalidlines` leaves out its VARARGPREP.
                let skip = usize::from(matches!(p.code.first(), Some(Op::VarargPrep { .. })));
                for &line in p.lines.iter().skip(skip) {
                    vm.raw_set(lines, Value::Int(i64::from(line)), Value::Bool(true))?;
                }
                set_field(vm, t, "activelines", Value::Table(lines))?;
            }
        }
        if what.contains(&b'f') {
            set_field(vm, t, "func", info.func)?;
        }
        vm.ret(&a, &[Value::Table(t)])
    }

    /// About a function value.
    fn function(vm: &Vm, f: Value) -> Info {
        let mut info = describe(vm, f);
        info.currentline = -1;
        info
    }

    /// About function `f`, with no position or name yet. The functions the
    /// libraries define in Lua (chunk `=[C]`) are C functions in C Lua,
    /// and are reported as such.
    fn describe(vm: &Vm, f: Value) -> Info {
        let (proto, nups) = match f {
            Value::Closure(c) => {
                let p = vm.heap.closure(c).proto.clone();
                let n = p.upvals.len();
                (Some(p).filter(|p| &*p.chunkname != "=[C]"), n)
            }
            Value::Native(n) => (None, vm.heap.native(n).upvals.len()),
            _ => (None, 0),
        };
        Info {
            func: f,
            proto,
            nups,
            currentline: -1,
            name: None,
            tail: false,
            transfer: (0, 0),
        }
    }

    /// Stack level `level` as C Lua counts it: on the running thread, 0 is
    /// `getinfo` itself and 1 the function that called it; on another
    /// thread, 0 is its innermost function. A coroutine's stack ends at
    /// its own function.
    fn at_level(vm: &Vm, co: Option<u32>, level: usize, a: &Args) -> Option<Info> {
        let (frames, stack, conts) = match co {
            None => (&vm.frames[..], &vm.stack[..], &vm.conts[..]),
            Some(id) => {
                let saved = vm.saved(id)?;
                (&saved.frames[..], &saved.stack[..], &saved.conts[..])
            }
        };
        // Innermost first; nothing from the bottom of a coroutine down; as
        // far as the level and its caller.
        let list: Vec<usize> = (0..frames.len())
            .rev()
            .take_while(|&i| !matches!(frames[i].kind, Kind::CoBase))
            .take(level.saturating_add(2))
            .collect();
        let named_by =
            |caller: Option<&usize>| caller.and_then(|&i| call_name(vm, frames, conts, i));
        if co.is_none() {
            if level == 0 {
                let mut info = describe(vm, Value::Native(a.func));
                info.name = named_by(list.first());
                return Some(info);
            }
            return frame_info(vm, frames, stack, &list, level - 1, named_by);
        }
        frame_info(vm, frames, stack, &list, level, named_by)
    }

    fn frame_info(
        vm: &Vm,
        frames: &[Frame],
        stack: &[Value],
        list: &[usize],
        at: usize,
        named_by: impl Fn(Option<&usize>) -> Option<(Vec<u8>, &'static str)>,
    ) -> Option<Info> {
        let index = *list.get(at)?;
        let frame = &frames[index];
        let mut info = match frame.kind {
            Kind::Lua { closure, tail, .. } => {
                let mut info = describe(vm, Value::Closure(closure));
                if let Some(p) = &info.proto {
                    info.currentline = i64::from(p.line_at(frame.pc.saturating_sub(1)));
                }
                info.tail = tail;
                info
            }
            Kind::Cont { .. } => describe(vm, stack.get(frame.func).copied().unwrap_or(Value::Nil)),
            Kind::Boundary | Kind::CoBase => describe(vm, Value::Nil),
        };
        // A hook about this frame runs: what it was given or gives back.
        if let Some(Frame {
            ret:
                Ret::Hook {
                    ftransfer,
                    ntransfer,
                    ..
                },
            ..
        }) = frames.get(index + 1)
        {
            if *ntransfer != 0 {
                info.transfer = (*ftransfer, *ntransfer);
            }
        }
        if let Ret::Hook { .. } = frame.ret {
            info.name = Some((b"?".to_vec(), "hook"));
        } else if !info.tail {
            info.name = named_by(list.get(at + 1));
        }
        Some(info)
    }

    /// The name the frame at `i` gave the function it called, as C Lua
    /// finds it: from the call instruction (or the instruction whose
    /// metamethod it is), or `__gc` for a finalizer; none from a host or
    /// library function.
    fn call_name(
        vm: &Vm,
        frames: &[Frame],
        conts: &[Cont],
        i: usize,
    ) -> Option<(Vec<u8>, &'static str)> {
        let frame = &frames[i];
        match frame.kind {
            Kind::Lua { closure, .. } => {
                let p = &vm.heap.closure(closure).proto;
                let pc = frame.pc.checked_sub(1)?;
                let op = p.code.get(pc)?;
                if matches!(op, Op::TForCall { .. }) {
                    return Some((b"for iterator".to_vec(), "for iterator"));
                }
                if let Some(event) = meta_event(op) {
                    return Some((event.as_bytes().to_vec(), "metamethod"));
                }
                let (name, kind) = match p.name_of(pc, 0)? {
                    VarInfo::ForIterator => {
                        return Some((b"for iterator".to_vec(), "for iterator"));
                    }
                    VarInfo::Local(n) => (n, "local"),
                    VarInfo::Upvalue(n) => (n, "upvalue"),
                    VarInfo::Global(n) => (n, "global"),
                    VarInfo::Field(n) => (n, "field"),
                    VarInfo::Method(n) => (n, "method"),
                    VarInfo::Constant(n) => (n, "constant"),
                };
                Some((name.to_vec(), kind))
            }
            Kind::Cont { .. } => {
                // Its continuation: one per waiting frame, in order.
                let k = frames[..i]
                    .iter()
                    .filter(|f| matches!(f.kind, Kind::Cont { .. }))
                    .count();
                match conts.get(k)? {
                    Cont::Finalize => Some((b"__gc".to_vec(), "metamethod")),
                    _ => None,
                }
            }
            Kind::Boundary | Kind::CoBase => None,
        }
    }
}
