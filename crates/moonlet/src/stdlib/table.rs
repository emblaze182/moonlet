//! The table library (manual §6.6).
//!
//! A plain table (one without a metatable) takes loops of raw accesses,
//! which is almost every call. On any other, an access may find a
//! metamethod to call: the function asks the VM for the call and goes on
//! from its state (a `LibCont`) when it has returned. `sort` has a Lua
//! version for those still, compiled once when the library opens.

use super::Bytes;
use super::{LibCont, LoadError, set_field};
use crate::heap::{HeldStr, Native, NativeKind};
use crate::number::{float_to_int, lt_float_int, lt_int_float};
use crate::value::*;
use crate::vm::{Args, Builtin, Cont, Event, Flow, RtError, Vm};
use std::borrow::Cow;

/// `sort` for what is not plain. Errors carry no position of their own
/// (the chunk is named `[C]`), as C Lua's do.
const IN_LUA: &str = r##"
local H = ...
local error = error
local function fail(msg) error(H.where() .. msg, 0) end
local function less(a, b) return a < b end
local function auxsort(a, lo, up, lt)
  while lo < up do
    if lt(a[up], a[lo]) then a[lo], a[up] = a[up], a[lo] end
    if up - lo == 1 then return end
    local p = (lo + up) // 2
    if lt(a[p], a[lo]) then
      a[p], a[lo] = a[lo], a[p]
    elseif lt(a[up], a[p]) then
      a[p], a[up] = a[up], a[p]
    end
    if up - lo == 2 then return end
    local P = a[p]
    a[p], a[up - 1] = a[up - 1], P
    local i, j = lo, up - 1
    while true do
      i = i + 1
      while lt(a[i], P) do
        if i == up - 1 then fail("invalid order function for sorting") end
        i = i + 1
      end
      j = j - 1
      while lt(P, a[j]) do
        if j < i then fail("invalid order function for sorting") end
        j = j - 1
      end
      if j < i then break end
      a[i], a[j] = a[j], a[i]
    end
    a[up - 1], a[i] = a[i], a[up - 1]
    if i - lo < up - i then
      auxsort(a, lo, i - 1, lt)
      lo = i + 1
    else
      auxsort(a, i + 1, up, lt)
      up = i - 1
    end
  end
end
return function(t, lt)
  local n = H.toint(#t)
  if n == nil then fail("object length is not an integer") end
  if n > 1 then
    if n >= 2147483647 then fail(H.argerr(1, "array too big")) end
    -- As C Lua: the order function is checked only for two or more items.
    if lt ~= nil and not H.isfunction(lt) then
      fail(H.argerr(2, "function expected, got " .. H.typename(lt)))
    end
    auxsort(t, 1, n, lt or less)
  end
end
"##;

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    // Helpers the Lua version uses.
    let helpers = vm.heap.new_table(0, 5)?;
    let h: [(&'static str, Builtin); 5] = [
        ("toint", h_toint),
        ("where", h_where),
        ("argerr", h_argerr),
        ("isfunction", h_isfunction),
        ("typename", h_typename),
    ];
    for (name, f) in h {
        let v = vm.builtin(name, f)?;
        set_field(vm, helpers, name, v)?;
    }
    let chunk = super::load_chunk(vm, IN_LUA.as_bytes(), "=[C]", None).map_err(|e| match e {
        LoadError::Syntax(m, _) => RtError::msg(m.into_text().0),
        LoadError::Memory => RtError::memory(),
    })?;
    // Run the chunk now, with the helpers, to get the Lua version.
    let slow = vm.run_now(chunk, &[Value::Table(helpers)])?;

    let lib = vm.heap.new_table(0, 8)?;
    let funcs: [(&'static str, Builtin); 7] = [
        ("insert", insert),
        ("remove", remove),
        ("move", move_),
        ("concat", concat),
        ("unpack", unpack),
        ("sort", sort),
        ("pack", pack),
    ];
    for (name, f) in funcs {
        let slow = if name == "sort" { &slow[..] } else { &[] };
        let n = vm.heap.new_native(Native {
            kind: NativeKind::Builtin(f),
            upvals: Box::from(slow),
            shown: 0,
            name: Cow::Owned(format!("table.{name}")),
        })?;
        set_field(vm, lib, name, Value::Native(n))?;
    }
    super::register_lib(vm, "table", lib)?;
    Ok(())
}

// ---- helpers for the Lua version ----

fn h_toint(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = to_int(vm, vm.arg(&a, 0)).map_or(Value::Nil, Value::Int);
    vm.ret(&a, &[v])
}

/// "chunk:line: " for an error raised in the Lua part, as C Lua's
/// `luaL_where(L, 1)` from the library function: the position of the code
/// that called it, if that is Lua code; nothing if `pcall` (say) did.
fn h_where(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let at = vm
        .lib_frames()
        .map(|(_, caller)| vm.position_of_frame(caller))
        .unwrap_or_default();
    let s = vm.new_string(if at.is_empty() {
        b"" as &[u8]
    } else {
        at.as_bytes()
    })?;
    vm.ret(&a, &[s])
}

/// "bad argument #i to 'name' (msg)" for argument `i` of the library
/// function the Lua part runs for, named as C Lua names it.
fn lib_arg_message(vm: &Vm, i: i64, msg: crate::text::Quoted) -> Result<Bytes, RtError> {
    let mem = &vm.heap.mem;
    Ok(match vm.lib_frames() {
        Some((wrapper, caller)) => {
            let own = match vm.stack.get(vm.frames[wrapper].func) {
                Some(Value::Native(n)) => Some(*n),
                _ => None,
            };
            let message = vm.arg_message(
                vm.call_site_name_at(caller),
                own,
                (i - 1).max(0) as usize,
                msg,
            );
            Bytes::formatted(mem, format_args!("{message}"))?
        }
        None => Bytes::formatted(mem, format_args!("bad argument #{i} ({msg})"))?,
    })
}

/// `H.argerr(i, msg)`: the message for a bad argument `i`.
fn h_argerr(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let i = vm.check_int(&a, 0)?;
    let msg = vm.check_str(&a, 1)?;
    let text = lib_arg_message(vm, i, crate::text::Quoted(&msg))?;
    let s = vm.new_string(&text)?;
    vm.ret(&a, &[s])
}

fn h_typename(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.type_name_of(vm.arg(&a, 0));
    let text = Bytes::formatted(&vm.heap.mem, format_args!("{t}"))?;
    let s = vm.new_string(&text)?;
    vm.ret(&a, &[s])
}

fn h_isfunction(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let ok = vm.arg(&a, 0).is_function();
    vm.ret(&a, &[Value::Bool(ok)])
}

// ---- the library ----

/// A table without a metatable: the fast path applies.
fn plain(vm: &Vm, v: Value) -> Option<TableRef> {
    match v {
        Value::Table(t) if vm.heap.table(t).meta.is_none() => Some(t),
        _ => None,
    }
}

/// What a function does with a table argument, for `check_tab`.
const TAB_R: u8 = 1;
const TAB_W: u8 = 2;
const TAB_L: u8 = 4;

/// C Lua's `checktab`: argument `i` is a table, or a value whose metatable
/// has (raw) the metamethods for what the function does with it; "table
/// expected" otherwise.
fn check_tab(vm: &Vm, a: &Args, i: usize, what: u8) -> Result<(), RtError> {
    let v = vm.arg(a, i);
    if matches!(v, Value::Table(_)) {
        return Ok(());
    }
    if let Some(mt) = vm.metatable(v) {
        let has = |e: Event| {
            !vm.heap
                .table(mt)
                .get_str(vm.event(e), &vm.heap.strings, vm.heap.seed)
                .is_nil()
        };
        if (what & TAB_R == 0 || has(Event::Index))
            && (what & TAB_W == 0 || has(Event::NewIndex))
            && (what & TAB_L == 0 || has(Event::Len))
        {
            return Ok(());
        }
    }
    Err(vm.type_error(a, i, "table"))
}

/// `v` as an integer, if it is one or converts to one.
fn to_int(vm: &Vm, v: Value) -> Option<i64> {
    match vm.to_number(v)? {
        Value::Int(i) => Some(i),
        Value::Float(f) => float_to_int(f),
        _ => None,
    }
}

/// Asks for a call from slot `at` on: of `call[0]`, with the rest of
/// `call`; then the function goes on with `then`.
fn ask<const N: usize>(
    vm: &mut Vm,
    at: usize,
    call: &[Value; N],
    then: LibCont,
) -> Result<Flow, RtError> {
    vm.ensure_stack(at + N)?;
    vm.stack[at..at + N].copy_from_slice(call);
    Ok(vm.call_then(at, N - 1, Cont::Lib(then)))
}

/// The function that goes on once it has the length of its table. (Four
/// bytes: with one, every call that leaves a `Cont` costs more.)
#[derive(Clone, Copy, Debug)]
#[repr(u32)]
pub(crate) enum AfterLen {
    Insert,
    Remove,
    Concat,
    Unpack,
}

/// Goes on with `then` and the length of the first argument, which a
/// `__len` may give.
#[inline(always)]
fn with_len(vm: &mut Vm, a: Args, then: AfterLen) -> Result<Flow, RtError> {
    let t = vm.arg(&a, 0);
    let len = match plain(vm, t) {
        Some(t) => vm.raw_len(t),
        None => match vm.len_or_handler(t, false)? {
            Ok(len) => len,
            Err(h) => {
                let n = a.n as u32;
                return ask(vm, a.base + a.n, &[h, t, t], LibCont::Len { n, then });
            }
        },
    };
    after_len(vm, a, len, then)
}

#[inline(always)]
fn after_len(vm: &mut Vm, a: Args, len: i64, then: AfterLen) -> Result<Flow, RtError> {
    match then {
        AfterLen::Insert => insert_into(vm, a, len),
        AfterLen::Remove => remove_from(vm, a, len),
        AfterLen::Concat => concat_to(vm, a, len),
        AfterLen::Unpack => {
            let i = vm.opt_int(&a, 1, 1)?;
            unpack_to(vm, a, i, len)
        }
    }
}

/// `with_len` once the `__len` has given `v`.
#[inline(never)]
pub(super) fn len_resume(
    vm: &mut Vm,
    base: usize,
    v: Value,
    n: usize,
    then: AfterLen,
) -> Result<Flow, RtError> {
    // The function itself is below its arguments, as at its call.
    let (Some(len), Value::Native(func)) = (to_int(vm, v), vm.stack[base - 1]) else {
        return Err(vm.rt_msg("object length is not an integer"));
    };
    let a = Args { base, n, func };
    match then {
        AfterLen::Insert | AfterLen::Remove => after_len(vm, a, len, then),
        // These change nothing, so they can start again.
        AfterLen::Concat | AfterLen::Unpack => {
            vm.or_collect(Some(base + n), move |vm| after_len(vm, a, len, then))
        }
    }
}

/// `insert`, `remove` or `move` where a table has a metatable. Each does
/// `dst[i + by] = src[i]` for every `i` from one to `to`, up or down, and
/// then its own end. The rest of its state is in the `SLOTS` slots below
/// its calls, above the arguments: those stay as they were, as a function
/// out of memory before its first call is called again with them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shift {
    i: i64,
    of: Shifter,
    /// What it does next.
    step: Step,
}

#[derive(Clone, Copy, Debug)]
enum Shifter {
    Insert,
    Remove,
    Move,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// `move` asks whether its tables are equal, so the ranges overlap,
    /// then goes the way that answer says.
    Compare,
    Equal,
    /// `remove` gets the element it returns, then keeps it.
    First,
    Keep,
    Get,
    Set,
    /// All are moved: `insert` and `remove` set the one at `to`.
    Last,
    Return,
}

/// `src`, `dst`, `to`, `by`, and the value `insert` sets last or `remove`
/// returns.
const SLOTS: usize = 5;
/// Two of them that change, counted down from the calls.
const TO: usize = 3;
const KEPT: usize = 1;

/// Starts a `Shift`.
fn shift(vm: &mut Vm, a: &Args, slots: [Value; SLOTS], s: Shift) -> Result<Flow, RtError> {
    let at = a.base + a.n + SLOTS;
    vm.stack[at - SLOTS..at].copy_from_slice(&slots);
    shift_from(vm, a.base, at, s)
}

/// Goes on with a `Shift`, to its end or to the next call. Its calls go
/// from slot `at` on, where the value got last is too, whether a call gave
/// it or not.
#[inline(never)]
pub(super) fn shift_from(
    vm: &mut Vm,
    base: usize,
    at: usize,
    mut s: Shift,
) -> Result<Flow, RtError> {
    let &[src, dst, Value::Int(mut to), Value::Int(by), mut kept] = &vm.stack[at - SLOTS..at]
    else {
        return Ok(Flow::Return(0));
    };
    loop {
        match s.step {
            Step::Compare => {
                s.step = Step::Equal;
                match vm.eq_or_handler(src, dst) {
                    Ok(equal) => vm.stack[at] = Value::Bool(equal),
                    Err(h) => return ask(vm, at, &[h, src, dst], LibCont::Shift(s)),
                }
            }
            Step::Equal => {
                if vm.stack[at].truthy() {
                    // Downwards: no element is overwritten before it moves.
                    (s.i, to) = (to, s.i);
                    vm.stack[at - TO] = Value::Int(to);
                }
                s.step = Step::Get;
            }
            Step::First | Step::Get => {
                vm.charge_steps(1)?;
                s.step = match s.step {
                    Step::First => Step::Keep,
                    _ => Step::Set,
                };
                let key = Value::Int(s.i);
                match vm.index_or_handler(src, key, false)? {
                    Ok(v) => vm.stack[at] = v,
                    Err((h, t)) => return ask(vm, at, &[h, t, key], LibCont::Shift(s)),
                }
            }
            Step::Keep => {
                kept = vm.stack[at];
                vm.stack[at - KEPT] = kept;
                s.step = if s.i < to { Step::Get } else { Step::Last };
                s.i = s.i.wrapping_add(1);
            }
            Step::Set => {
                vm.charge_steps(1)?;
                let (key, v) = (Value::Int(s.i.wrapping_add(by)), vm.stack[at]);
                if s.i == to {
                    s.step = Step::Last;
                } else {
                    s.step = Step::Get;
                    s.i += if s.i < to { 1 } else { -1 };
                }
                let set = vm.or_collect(Some(at + 1), move |vm| {
                    vm.newindex_or_handler(dst, key, v, false)
                });
                if let Some((h, t)) = set? {
                    return ask(vm, at, &[h, t, key, v], LibCont::Shift(s));
                }
            }
            Step::Last => {
                let v = match s.of {
                    Shifter::Insert => kept,
                    Shifter::Remove => Value::Nil,
                    Shifter::Move => {
                        vm.stack[base] = dst;
                        return Ok(Flow::Return(1));
                    }
                };
                vm.charge_steps(1)?;
                s.step = Step::Return;
                let key = Value::Int(to);
                let set = vm.or_collect(Some(at + 1), move |vm| {
                    vm.newindex_or_handler(dst, key, v, false)
                });
                if let Some((h, t)) = set? {
                    return ask(vm, at, &[h, t, key, v], LibCont::Shift(s));
                }
            }
            Step::Return => {
                vm.stack[base] = kept;
                let returns_it = matches!(s.of, Shifter::Remove);
                return Ok(Flow::Return(usize::from(returns_it)));
            }
        }
    }
}

/// Even after division a range can cost more than usize::MAX on 32-bit.
/// Both rates leave at most 60 bits, which fit the VM's step counter.
fn charge_range(vm: &mut Vm, steps: u64) -> Result<(), RtError> {
    vm.steps = vm.steps.saturating_sub(steps as i64);
    vm.charge_steps(0)
}

/// `Shift`'s loop between plain tables (or within one). The arguments end
/// at `end`.
fn raw_shift(
    vm: &mut Vm,
    end: usize,
    src: TableRef,
    dst: TableRef,
    from: i64,
    to: i64,
    by: i64,
) -> Result<(), RtError> {
    charge_range(vm, from.abs_diff(to) / 16)?;
    let up = if from < to { 1 } else { -1 };
    let mut i = from;
    loop {
        let v = vm.raw_get(src, Value::Int(i));
        let key = Value::Int(i.wrapping_add(by));
        vm.or_collect(Some(end), move |vm| vm.raw_set(dst, key, v))?;
        if i == to {
            return Ok(());
        }
        i += up;
    }
}

fn insert(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_W | TAB_L)?;
    with_len(vm, a, AfterLen::Insert)
}

#[inline(always)]
fn insert_into(vm: &mut Vm, a: Args, len: i64) -> Result<Flow, RtError> {
    let end = len.wrapping_add(1);
    let pos = match a.n {
        2 => end,
        3 => {
            let pos = vm.check_int(&a, 1)?;
            // 1 <= pos <= end, counted unsigned as C Lua does: `end` may
            // be the smallest integer.
            if (pos as u64).wrapping_sub(1) >= end as u64 {
                return Err(vm.arg_error(&a, 1, "position out of bounds"));
            }
            pos
        }
        _ => return Err(vm.rt_msg("wrong number of arguments to 'insert'")),
    };
    let (t, v) = (vm.arg(&a, 0), vm.arg(&a, a.n - 1));
    let Some(p) = plain(vm, t) else {
        let s = Shift {
            i: len,
            of: Shifter::Insert,
            step: if end > pos { Step::Get } else { Step::Last },
        };
        let slots = [t, t, Value::Int(pos), Value::Int(1), v];
        return shift(vm, &a, slots, s);
    };
    let args_end = a.base + a.n;
    if end > pos {
        raw_shift(vm, args_end, p, p, len, pos, 1)?;
    }
    let key = Value::Int(pos);
    let (tables, seed) = (&mut vm.heap.tables, &vm.heap.seed);
    if !vm.heap.gc.store_hot(tables, seed, p, key, v) {
        vm.or_collect(Some(args_end), move |vm| vm.raw_set(p, key, v))?;
    }
    Ok(Flow::Return(0))
}

fn remove(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_W | TAB_L)?;
    with_len(vm, a, AfterLen::Remove)
}

#[inline(always)]
fn remove_from(vm: &mut Vm, a: Args, len: i64) -> Result<Flow, RtError> {
    let pos = vm.opt_int(&a, 1, len)?;
    // 1 <= pos <= len + 1, counted unsigned as C Lua does.
    if pos != len && (pos as u64).wrapping_sub(1) > len as u64 {
        return Err(vm.arg_error(&a, 1, "position out of bounds"));
    }
    let t = vm.arg(&a, 0);
    let to = pos.max(len);
    let Some(p) = plain(vm, t) else {
        let s = Shift {
            i: pos,
            of: Shifter::Remove,
            step: Step::First,
        };
        let slots = [t, t, Value::Int(to), Value::Int(-1), Value::Nil];
        return shift(vm, &a, slots, s);
    };
    // In a slot: once the next one is in its place, nothing else holds it.
    let kept = a.base + a.n;
    vm.stack[kept] = vm.raw_get(p, Value::Int(pos));
    if pos < len {
        raw_shift(vm, kept + 1, p, p, pos + 1, len, -1)?;
    }
    let to = Value::Int(to);
    let (tables, seed) = (&mut vm.heap.tables, &vm.heap.seed);
    if !vm.heap.gc.store_hot(tables, seed, p, to, Value::Nil) {
        vm.raw_set(p, to, Value::Nil)?;
    }
    vm.stack[a.base] = vm.stack[kept];
    Ok(Flow::Return(1))
}

fn move_(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // As C Lua: the positions first, then the tables.
    let f = vm.check_int(&a, 1)?;
    let e = vm.check_int(&a, 2)?;
    let t = vm.check_int(&a, 3)?;
    let tt = if vm.arg(&a, 4).is_nil() { 0 } else { 4 };
    check_tab(vm, &a, 0, TAB_R)?;
    check_tab(vm, &a, tt, TAB_W)?;
    let (src, dst) = (vm.arg(&a, 0), vm.arg(&a, tt));
    if e < f {
        return vm.ret(&a, &[dst]);
    }
    if !(f > 0 || e < i64::MAX.wrapping_add(f)) {
        return Err(vm.arg_error(&a, 2, "too many elements to move"));
    }
    if t > i64::MAX - (e - f) {
        return Err(vm.arg_error(&a, 3, "destination wrap around"));
    }
    let by = t.wrapping_sub(f);
    // Upwards, but where that overwrites elements before they are moved.
    let overlaps = t > f && t <= e;
    if let (Some(p), Some(q)) = (plain(vm, src), plain(vm, dst)) {
        let (from, to) = if overlaps && p == q { (e, f) } else { (f, e) };
        raw_shift(vm, a.base + a.n, p, q, from, to, by)?;
        return vm.ret(&a, &[dst]);
    }
    let s = Shift {
        i: f,
        of: Shifter::Move,
        step: if overlaps { Step::Compare } else { Step::Get },
    };
    let slots = [src, dst, Value::Int(e), Value::Int(by), Value::Nil];
    shift(vm, &a, slots, s)
}

/// `concat` on its way: the text so far, and the elements `i` to `j` left.
#[derive(Debug)]
pub(crate) struct Join {
    out: Bytes,
    sep: HeldStr,
    i: i64,
    j: i64,
}

/// Adds element `i`, which is `v`, to the text.
#[inline(always)]
fn add_element(vm: &mut Vm, out: &mut Bytes, v: Value, i: i64) -> Result<(), RtError> {
    match v {
        Value::Str(s) => {
            let bytes = vm.heap.bytes(s);
            if bytes.len() <= out.data.capacity() - out.len() {
                out.data.extend_from_slice(bytes);
            } else {
                out.append(vm, &vm.heap.str(s).held())?;
            }
        }
        Value::Int(_) | Value::Float(_) => {
            out.append(vm, &vm.tostring_basic(v).unwrap_or_default())?
        }
        _ => {
            return Err(vm.rt_msg(format!(
                "invalid value ({}) at index {i} in table for 'concat'",
                v.type_name()
            )));
        }
    }
    Ok(())
}

/// Returns the text.
fn finish_concat(vm: &mut Vm, base: usize, out: Bytes) -> Result<Flow, RtError> {
    vm.stack[base] = vm.finish_string(&out)?;
    Ok(Flow::Return(1))
}

fn concat(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_L)?;
    with_len(vm, a, AfterLen::Concat)
}

fn concat_to(vm: &mut Vm, a: Args, len: i64) -> Result<Flow, RtError> {
    let sep = vm.opt_str(&a, 1)?.unwrap_or_else(|| HeldStr::new(b""));
    let i = vm.opt_int(&a, 2, 1)?;
    let j = vm.opt_int(&a, 3, len)?;
    let mut out = Bytes::default();
    if i > j {
        return finish_concat(vm, a.base, out);
    }
    let Some(t) = plain(vm, vm.arg(&a, 0)) else {
        let st = Join { out, sep, i, j };
        return concat_from(vm, a.base, Box::new(st));
    };
    // Read through once: the loop adds it after every element.
    let sep: &[u8] = &sep;
    let mut k = i;
    loop {
        let v = vm.raw_get(t, Value::Int(k));
        add_element(vm, &mut out, v, k)?;
        if k == j {
            break;
        }
        out.append(vm, sep)?;
        k += 1;
    }
    charge_range(vm, j.abs_diff(i) / 64)?;
    finish_concat(vm, a.base, out)
}

/// `concat` where the table has a metatable: element `st.i` and those
/// after it.
fn concat_from(vm: &mut Vm, base: usize, mut st: Box<Join>) -> Result<Flow, RtError> {
    loop {
        vm.charge_steps(1)?;
        let key = Value::Int(st.i);
        match vm.index_or_handler(vm.stack[base], key, false)? {
            Ok(v) => {
                if st.add(vm, v)? {
                    return finish_concat(vm, base, st.out);
                }
            }
            Err((h, t)) => return ask(vm, base + 1, &[h, t, key], LibCont::Concat(st)),
        }
    }
}

impl Join {
    /// Adds element `i`, which is `v`; whether it was the last.
    fn add(&mut self, vm: &mut Vm, v: Value) -> Result<bool, RtError> {
        add_element(vm, &mut self.out, v, self.i)?;
        let last = self.i == self.j;
        if !last {
            self.out.append(vm, &self.sep)?;
            self.i += 1;
        }
        Ok(last)
    }
}

/// `concat_from` once an `__index` has given `v`.
#[inline(never)]
pub(super) fn concat_resume(
    vm: &mut Vm,
    base: usize,
    v: Value,
    mut st: Box<Join>,
) -> Result<Flow, RtError> {
    if st.add(vm, v)? {
        return finish_concat(vm, base, st.out);
    }
    concat_from(vm, base, st)
}

fn unpack(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // As C Lua: no check of the first argument, only of the positions.
    let i = vm.opt_int(&a, 1, 1)?;
    if vm.arg(&a, 2).is_nil() {
        return with_len(vm, a, AfterLen::Unpack);
    }
    let j = vm.check_int(&a, 2)?;
    unpack_to(vm, a, i, j)
}

#[inline(always)]
fn unpack_to(vm: &mut Vm, a: Args, i: i64, j: i64) -> Result<Flow, RtError> {
    if i > j {
        return Ok(Flow::Return(0));
    }
    // Counted unsigned: `j - i` may be no integer.
    let n = (j.wrapping_sub(i) as u64).saturating_add(1);
    if n >= 1_000_000 {
        return Err(vm.rt_msg("too many results to unpack"));
    }
    let n = n as usize;
    let t = vm.arg(&a, 0);
    let Some(t) = plain(vm, t) else {
        // Above the arguments, as for `Shift`.
        let first = a.base + a.n + 2;
        vm.stack[first - 2] = t;
        vm.stack[first - 1] = Value::Int(i);
        return unpack_from(vm, a.base, first, 0, n as u32);
    };
    vm.ensure_stack(a.base + n + 1)?;
    if n >= 16 {
        vm.charge_steps(n / 16)?;
    }
    for k in 0..n {
        vm.stack[a.base + k] = vm.raw_get(t, Value::Int(i + k as i64));
    }
    Ok(Flow::Return(n))
}

/// `unpack` where a table has a metatable: element `next` of `n` and those
/// after it, each to its place from slot `first` on, where a call for it
/// leaves it too. Below those are the table and the first one's index.
#[inline(never)]
pub(super) fn unpack_from(
    vm: &mut Vm,
    base: usize,
    first: usize,
    mut next: u32,
    n: u32,
) -> Result<Flow, RtError> {
    let end = first + n as usize;
    vm.ensure_stack(end)?;
    let (t, Value::Int(i)) = (vm.stack[first - 2], vm.stack[first - 1]) else {
        return Ok(Flow::Return(0));
    };
    while next < n {
        vm.charge_steps(1)?;
        let at = first + next as usize;
        let key = Value::Int(i + i64::from(next));
        next += 1;
        match vm.index_or_handler(t, key, false)? {
            Ok(v) => vm.stack[at] = v,
            Err((h, t)) => return ask(vm, at, &[h, t, key], LibCont::Unpack { next, n }),
        }
    }
    vm.stack.copy_within(first..end, base);
    Ok(Flow::Return(n as usize))
}

fn pack(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.heap.new_table(a.n, 1)?;
    for k in 0..a.n {
        let v = vm.stack[a.base + k];
        vm.raw_set(t, Value::Int(k as i64 + 1), v)?;
    }
    let n = vm.new_string(b"n")?;
    vm.raw_set(t, n, Value::Int(a.n as i64))?;
    vm.ret(&a, &[Value::Table(t)])
}

/// `a < b` for two numbers, as Lua compares them.
fn num_lt(a: Value, b: Value) -> bool {
    match (a, b) {
        (Value::Int(p), Value::Int(q)) => p < q,
        (Value::Float(p), Value::Float(q)) => p < q,
        (Value::Int(p), Value::Float(q)) => lt_int_float(p, q),
        (Value::Float(p), Value::Int(q)) => lt_float_int(p, q),
        _ => false,
    }
}

/// Hands the call to the Lua version of the function.
fn to_lua(vm: &mut Vm, a: &Args) -> Result<Flow, RtError> {
    let slow = vm
        .heap
        .native(a.func)
        .upvals
        .first()
        .copied()
        .unwrap_or(Value::Nil);
    let at = a.base + a.n;
    vm.ensure_stack(at + a.n + 2)?;
    vm.stack[at] = slow;
    vm.stack.copy_within(a.base..a.base + a.n, at + 1);
    Ok(vm.call_then(at, a.n, Cont::Lib(LibCont::Pass)))
}

fn sort(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_W | TAB_L)?;
    let comp = vm.arg(&a, 1);
    // As C Lua: the order function is checked only for two or more items
    // (the Lua version checks it after taking the length).
    if let Some(t) = plain(vm, vm.arg(&a, 0))
        && vm.raw_len(t) > 1
        && !comp.is_nil()
        && !comp.is_function()
    {
        return Err(vm.type_error(&a, 1, "function"));
    }
    // Plain numbers or plain strings, no comparison function: sort here.
    if let (Some(t), true) = (plain(vm, vm.arg(&a, 0)), comp.is_nil()) {
        let n = vm.raw_len(t);
        if n >= i32::MAX as i64 {
            return Err(vm.arg_error(&a, 0, "array too big"));
        }
        let bytes = (n as usize)
            .checked_mul(size_of::<Value>())
            .ok_or_else(RtError::memory)?;
        let _room = vm.heap.mem.temporary(bytes)?;
        let mut items = Vec::new();
        items
            .try_reserve_exact(n as usize)
            .map_err(|_| RtError::memory())?;
        for i in 1..=n {
            items.push(vm.raw_get(t, Value::Int(i)));
        }
        let numbers = items.iter().all(|v| match v {
            Value::Int(_) => true,
            Value::Float(f) => !f.is_nan(),
            _ => false,
        });
        let strings = items.iter().all(|v| matches!(v, Value::Str(_)));
        if numbers || strings {
            vm.charge_steps(
                items
                    .len()
                    .saturating_mul(64 - (items.len() as u64).leading_zeros() as usize)
                    / 4,
            )?;
            if numbers {
                items.sort_unstable_by(|x, y| {
                    if num_lt(*x, *y) {
                        std::cmp::Ordering::Less
                    } else if num_lt(*y, *x) {
                        std::cmp::Ordering::Greater
                    } else {
                        std::cmp::Ordering::Equal
                    }
                });
            } else {
                let heap = &vm.heap;
                items.sort_unstable_by(|x, y| match (x, y) {
                    (Value::Str(p), Value::Str(q)) => {
                        let (p, q) = (heap.bytes(*p), heap.bytes(*q));
                        heap.strings.add_work(p.len().min(q.len()));
                        p.cmp(q)
                    }
                    _ => std::cmp::Ordering::Equal,
                });
            }
            for (i, v) in items.into_iter().enumerate() {
                vm.raw_set(t, Value::Int(i as i64 + 1), v)?;
            }
            return Ok(Flow::Return(0));
        }
    }
    to_lua(vm, &a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_shift_charges_the_full_distance_before_the_first_store() {
        let mut vm = Vm::new().unwrap();
        let src = vm.heap.new_table(1, 0).unwrap();
        let dst = vm.heap.new_table(0, 0).unwrap();
        vm.raw_set(src, Value::Int(1), Value::Bool(true)).unwrap();
        // Even a missed charge stops at the first store.
        vm.heap.mem.limit = vm.heap.mem.total();
        for distance in [1_i64 << 32, 1_i64 << 40] {
            vm.steps = 0;
            let err = raw_shift(&mut vm, 0, src, dst, 1, 1 + distance, 0).unwrap_err();
            assert!(matches!(*err.0, crate::vm::Raised::Steps), "{err:?}");
            assert_eq!(vm.steps, -(distance / 16));
        }
    }

    /// Out of memory, a function is called again once garbage is
    /// collected: with its arguments as they were, and its table too.
    #[test]
    fn out_of_memory_a_function_starts_again() {
        let script = r##"
            local meta, n = {__len = ... and function(t) return rawlen(t) end or nil}, 200
            local list = setmetatable({}, meta)
            for k = 1, n do
              local garbage
              for i = 1, 40 do garbage = {garbage, {}, {}, {}} end
              local ok, e = pcall(function() table.insert(list, 1, k) end)
              if not ok then return e end
            end
            local first, count
            local ok, e = pcall(function() first, count = table.unpack(list), select("#", table.unpack(list)) end)
            if not ok then return e end
            for k = 1, n do assert(list[k] == n + 1 - k) end
            assert(first == n and count == n and table.concat(list, ","):sub(-6) == ",3,2,1")
            return "done"
        "##;
        let mut done = 0;
        for limit in (2..120).step_by(2).map(|k| k * 1024) {
            for len in [false, true] {
                let lua = crate::Lua::new();
                let f = lua.load(script).into_function().unwrap();
                lua.set_memory_limit(lua.used_memory() + limit).unwrap();
                let r = f.call::<String>(len).unwrap_or_else(|e| e.to_string());
                done += usize::from(r == "done");
                assert!(r == "done" || r.contains("not enough memory"), "{r}");
            }
        }
        assert!(done > 20, "{done}");
    }

    /// A table with holes, whose elements move by one, and whose hash part
    /// must grow after some have moved. Out of memory there, a function
    /// goes on from that element once garbage is collected. Where that
    /// frees nothing yet, as garbage with finalizers, it fails, and is not
    /// started again: either way no element moves twice. What `remove`
    /// returns, which nothing else holds by then, is still there.
    #[test]
    fn out_of_memory_no_element_moves_twice() {
        let script = r##"
            local name, meta, finalizers = ...
            meta = ({empty = {}, len = {__len = function() return 72 end}})[meta]
            -- The first new key takes the last free node, for `remove` none.
            local t = {[8] = {8}, [9] = {9}, [18] = {18}, [36] = {36}, [71] = {71}, [72] = {72},
              x = 0, y = name == "remove" and 0 or nil}
            for i = 1, 5 do t[i] = {i} end
            t[2], t[3] = nil, nil
            setmetatable(t, meta)
            assert(#t == 72)
            local by = name == "remove" and -1 or 1
            local want = {[1] = name == "insert" and 0 or name == "move" and 1 or nil}
            for i = 1, 72 do if t[i] and i + by > 0 then want[i + by] = i end end
            local new = {0}
            local calls = {
              insert = function() table.insert(t, 1, new) end,
              remove = function() assert(table.remove(t, 1)[1] == 1) end,
              move = function() table.move(t, 1, 72, 2) end,
            }
            -- So that the calls below need no more stack.
            local function deep(n) return n == 0 or not deep(n - 1) end
            deep(30)
            collectgarbage() collectgarbage("stop")
            local garbage = {__gc = finalizers and function() end or nil}
            for i = 1, 300 do setmetatable({i, {}}, garbage) end
            return function()
              local ok, e = pcall(calls[name])
              for i = 1, 74 do
                local v = t[i] and t[i][1]
                assert(v == want[i] or not ok and (not v or v == i or v == i - by), i)
              end
              return ok and "moved" or e
            end
        "##;
        for name in ["insert", "remove", "move"] {
            for meta in ["none", "empty", "len"] {
                let mut failed = 0;
                // Each state hashes in its own way.
                for n in 0..40 {
                    let finalizers = n % 2 == 1;
                    let lua = crate::Lua::new();
                    let f = lua.load(script).into_function().unwrap();
                    let f: crate::Function = f.call((name, meta, finalizers)).unwrap();
                    lua.set_memory_limit(lua.used_memory() + 100).unwrap();
                    let r = f.call::<String>(()).unwrap_or_else(|e| e.to_string());
                    let fails = finalizers && r == "not enough memory";
                    assert!(fails || r == "moved", "{name} {meta} {finalizers}: {r}");
                    failed += usize::from(fails);
                }
                assert!(failed > 0, "{name} {meta}");
            }
        }
    }
}
