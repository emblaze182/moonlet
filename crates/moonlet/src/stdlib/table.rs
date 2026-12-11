//! The table library (manual §6.6).
//!
//! A plain table (one without a metatable) takes a native fast path,
//! which is almost every call. Anything else goes to a Lua version of the
//! same function, compiled once when the library opens: there, `__index`,
//! `__newindex`, `__len` and comparison functions simply work.

use super::{LibCont, LoadError, set_field};
use crate::heap::{Native, NativeKind};
use crate::number::{float_to_int, lt_float_int, lt_int_float};
use crate::value::*;
use crate::vm::{Args, Builtin, Cont, Event, Flow, Request, RtError, Vm};
use std::borrow::Cow;

/// The Lua versions, for tables with metamethods. Errors carry no position
/// of their own (the chunk is named `[C]`), as C Lua's do.
const IN_LUA: &str = r##"
local H = ...
local error, select = error, select
local function fail(msg) error(H.where() .. msg, 0) end
local function len(t)
  local n = H.toint(#t)
  if n == nil then fail("object length is not an integer") end
  return n
end
local function argint(v, i)
  local n = H.toint(v)
  if n == nil then fail(H.argmsg(v, i)) end
  return n
end
local T = {}
function T.insert(t, ...)
  local n = select("#", ...)
  local e = len(t) + 1
  if n == 1 then
    t[e] = ...
    return
  end
  if n ~= 2 then fail("wrong number of arguments to 'insert'") end
  local pos, v = ...
  pos = argint(pos, 2)
  if not H.ult(pos - 1, e) then fail(H.argerr(2, "position out of bounds")) end
  for i = e, pos + 1, -1 do t[i] = t[i - 1] end
  t[pos] = v
end
function T.remove(t, ...)
  local size = len(t)
  local pos = size
  if select("#", ...) > 0 and (...) ~= nil then
    pos = argint((...), 2)
    if pos ~= size and not H.ult(pos - 1, size + 1) then
      fail(H.argerr(2, "position out of bounds"))
    end
  end
  local v = t[pos]
  while pos < size do
    t[pos] = t[pos + 1]
    pos = pos + 1
  end
  if pos <= size or select("#", ...) == 0 or (...) == nil then t[pos] = nil end
  return v
end
function T.move(a1, f, e, t, a2)
  if a2 == nil then a2 = a1 end
  f, e, t = argint(f, 2), argint(e, 3), argint(t, 4)
  if e >= f then
    if not (f > 0 or e < H.maxint + f) then fail(H.argerr(3, "too many elements to move")) end
    if t > H.maxint - (e - f) then fail(H.argerr(4, "destination wrap around")) end
    if t > e or t <= f or (a1 ~= a2) then
      for i = 0, e - f do a2[t + i] = a1[f + i] end
    else
      for i = e - f, 0, -1 do a2[t + i] = a1[f + i] end
    end
  end
  return a2
end
function T.concat(t, sep, i, j)
  sep = sep or ""
  i = i == nil and 1 or argint(i, 3)
  j = j == nil and len(t) or argint(j, 4)
  local parts = {}
  for k = i, j do
    local v = t[k]
    if not H.isstringlike(v) then
      fail("invalid value (" .. H.typename(v) .. ") at index " .. k .. " in table for 'concat'")
    end
    parts[#parts + 1] = v
  end
  return H.join(parts, sep)
end
function T.unpack(t, i, j)
  i = i == nil and 1 or argint(i, 2)
  j = j == nil and len(t) or argint(j, 3)
  if i > j then return end
  -- Counted unsigned, as C Lua does: j - i may wrap around.
  if not H.ult(j - i, 1000000) then fail("too many results to unpack") end
  local list = {}
  for k = i, j do list[k - i + 1] = t[k] end
  return H.unpack_list(list, j - i + 1)
end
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
function T.sort(t, lt)
  local n = len(t)
  if n > 1 then
    if n >= 2147483647 then fail(H.argerr(1, "array too big")) end
    -- As C Lua: the order function is checked only for two or more items.
    if lt ~= nil and not H.isfunction(lt) then
      fail(H.argerr(2, "function expected, got " .. H.typename(lt)))
    end
    auxsort(t, 1, n, lt or less)
  end
end
return T
"##;

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    // Helpers the Lua versions use.
    let helpers = vm.heap.new_table(0, 10)?;
    let h: [(&'static str, Builtin); 10] = [
        ("toint", h_toint),
        ("ult", h_ult),
        ("where", h_where),
        ("argmsg", h_argmsg),
        ("argerr", h_argerr),
        ("isfunction", h_isfunction),
        ("isstringlike", h_isstringlike),
        ("join", h_join),
        ("unpack_list", h_unpack_list),
        ("typename", h_typename),
    ];
    for (name, f) in h {
        let v = vm.builtin(name, f)?;
        set_field(vm, helpers, name, v)?;
    }
    set_field(vm, helpers, "maxint", Value::Int(i64::MAX))?;
    let chunk = super::load_chunk(vm, IN_LUA.as_bytes(), "=[C]", None).map_err(|e| match e {
        LoadError::Syntax(m, _) => RtError::msg(m),
        LoadError::Memory => RtError::memory(),
    })?;
    // Run the chunk now, with the helpers, to get the Lua versions.
    let impls = vm.run_now(chunk, &[Value::Table(helpers)])?;
    let Some(Value::Table(impls)) = impls.first().copied() else {
        return Err(RtError::msg("table library did not load".into()));
    };
    vm.registry.push(Value::Table(impls));

    let lib = vm.heap.new_table(0, 8)?;
    let funcs: [(&'static str, Builtin); 6] = [
        ("insert", insert),
        ("remove", remove),
        ("move", move_),
        ("concat", concat),
        ("unpack", unpack),
        ("sort", sort),
    ];
    for (name, f) in funcs {
        let key = vm.new_string(name.as_bytes())?;
        let slow = vm.raw_get(impls, key);
        let n = vm.heap.new_native(Native {
            kind: NativeKind::Builtin(f),
            upvals: Box::new([slow]),
            shown: 0,
            name: Cow::Owned(format!("table.{name}")),
        })?;
        vm.raw_set(lib, key, Value::Native(n))?;
    }
    let pack = vm.builtin_named(Cow::Borrowed("table.pack"), pack)?;
    set_field(vm, lib, "pack", pack)?;
    super::register_lib(vm, "table", lib)?;
    Ok(())
}

// ---- helpers for the Lua versions ----

fn h_toint(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = match vm.to_number(vm.arg(&a, 0)) {
        Some(Value::Int(i)) => Value::Int(i),
        Some(Value::Float(f)) => float_to_int(f).map_or(Value::Nil, Value::Int),
        _ => Value::Nil,
    };
    vm.ret(&a, &[v])
}

fn h_ult(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let (x, y) = (vm.check_int(&a, 0)?, vm.check_int(&a, 1)?);
    vm.ret(&a, &[Value::Bool((x as u64) < (y as u64))])
}

/// The position of the code that called the table function: the first
/// Lua frame below the library's own.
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
fn lib_arg_message(vm: &Vm, i: i64, msg: &str) -> String {
    match vm.lib_frames() {
        Some((wrapper, caller)) => {
            let own = match vm.stack.get(vm.frames[wrapper].func) {
                Some(Value::Native(n)) => vm.heap.native(*n).name.to_string(),
                _ => "?".to_string(),
            };
            vm.arg_message(
                vm.call_site_name_at(caller),
                &own,
                (i - 1).max(0) as usize,
                msg,
            )
        }
        None => format!("bad argument #{i} ({msg})"),
    }
}

/// `H.argerr(i, msg)`: the message for a bad argument `i`.
fn h_argerr(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let i = vm.check_int(&a, 0)?;
    let msg = vm.check_str(&a, 1)?;
    let text = lib_arg_message(vm, i, &crate::text::lossless(&msg));
    let s = vm.new_string(&crate::text::to_bytes(&text))?;
    vm.ret(&a, &[s])
}

/// `H.argmsg(v, i)`: "bad argument #i to 'name' (number expected, got X)".
fn h_argmsg(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = vm.arg(&a, 0);
    let i = vm.check_int(&a, 1)?;
    let detail = match v {
        Value::Float(_) => "number has no integer representation".to_string(),
        Value::Str(_) if vm.to_number(v).is_some() => {
            "number has no integer representation".to_string()
        }
        other => format!(
            "number expected, got {}",
            if other.is_nil() {
                "nil".to_string()
            } else {
                vm.type_name_of(other)
            }
        ),
    };
    let text = lib_arg_message(vm, i, &detail);
    let s = vm.new_string(&crate::text::to_bytes(&text))?;
    vm.ret(&a, &[s])
}

fn h_typename(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.type_name_of(vm.arg(&a, 0));
    let s = vm.new_string(t.as_bytes())?;
    vm.ret(&a, &[s])
}

fn h_isfunction(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let ok = vm.arg(&a, 0).is_function();
    vm.ret(&a, &[Value::Bool(ok)])
}

fn h_isstringlike(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let ok = matches!(
        vm.arg(&a, 0),
        Value::Str(_) | Value::Int(_) | Value::Float(_)
    );
    vm.ret(&a, &[Value::Bool(ok)])
}

/// Joins the strings and numbers of a plain list with `sep`.
fn h_join(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_table(&a, 0)?;
    let sep = vm.check_str(&a, 1)?;
    let n = vm.raw_len(t);
    join(vm, &a, t, &sep, 1, n)
}

/// The first `n` values of a plain list.
fn h_unpack_list(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let t = vm.check_table(&a, 0)?;
    let n = vm.check_int(&a, 1)?.max(0) as usize;
    vm.ensure_stack(a.base + n + 1)?;
    for k in 0..n {
        vm.stack[a.base + k] = vm.raw_get(t, Value::Int(k as i64 + 1));
    }
    Ok(Flow::Return(n))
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
/// has (raw) the metamethods for what the function does with it, which the
/// Lua version then uses; "table expected" otherwise.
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
    Ok(vm.ask(Request::Call {
        at,
        nargs: a.n,
        then: Cont::Lib(Box::new(LibCont::Pass)),
    }))
}

fn insert(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_W | TAB_L)?;
    let Some(t) = plain(vm, vm.arg(&a, 0)) else {
        return to_lua(vm, &a);
    };
    let n = vm.raw_len(t);
    match a.n {
        2 => {
            let v = vm.arg(&a, 1);
            vm.raw_set(t, Value::Int(n.wrapping_add(1)), v)?;
        }
        3 => {
            let pos = vm.check_int(&a, 1)?;
            // 1 <= pos <= n + 1
            if (pos as u64).wrapping_sub(1) >= (n as u64).wrapping_add(1) {
                return Err(vm.arg_error(&a, 1, "position out of bounds"));
            }
            let v = vm.arg(&a, 2);
            // Grow first, so a memory error leaves the table as it was.
            let last = vm.raw_get(t, Value::Int(n));
            vm.raw_set(t, Value::Int(n + 1), last)?;
            vm.charge_steps((n - pos).max(0) as usize / 16)?;
            let mut i = n;
            while i > pos {
                let prev = vm.raw_get(t, Value::Int(i - 1));
                vm.raw_set(t, Value::Int(i), prev)?;
                i -= 1;
            }
            vm.raw_set(t, Value::Int(pos), v)?;
        }
        _ => return Err(vm.rt_msg("wrong number of arguments to 'insert'")),
    }
    Ok(Flow::Return(0))
}

fn remove(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_W | TAB_L)?;
    let Some(t) = plain(vm, vm.arg(&a, 0)) else {
        return to_lua(vm, &a);
    };
    let size = vm.raw_len(t);
    let given = a.n >= 2 && !vm.arg(&a, 1).is_nil();
    let pos = if given { vm.check_int(&a, 1)? } else { size };
    if given && pos != size && (pos as u64).wrapping_sub(1) > size as u64 {
        return Err(vm.arg_error(&a, 1, "position out of bounds"));
    }
    let removed = vm.raw_get(t, Value::Int(pos));
    vm.charge_steps((size - pos).max(0) as usize / 16)?;
    let mut i = pos;
    while i < size {
        let next = vm.raw_get(t, Value::Int(i + 1));
        vm.raw_set(t, Value::Int(i), next)?;
        i += 1;
    }
    if i <= size || !given {
        vm.raw_set(t, Value::Int(i), Value::Nil)?;
    }
    vm.ret(&a, &[removed])
}

fn move_(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // As C Lua: the positions first, then the tables.
    let f = vm.check_int(&a, 1)?;
    let e = vm.check_int(&a, 2)?;
    let t = vm.check_int(&a, 3)?;
    let tt = if vm.arg(&a, 4).is_nil() { 0 } else { 4 };
    check_tab(vm, &a, 0, TAB_R)?;
    check_tab(vm, &a, tt, TAB_W)?;
    let dest = vm.arg(&a, tt);
    let (Some(src), Some(dst)) = (plain(vm, vm.arg(&a, 0)), plain(vm, dest)) else {
        return to_lua(vm, &a);
    };
    if e >= f {
        if !(f > 0 || e < i64::MAX.wrapping_add(f)) {
            return Err(vm.arg_error(&a, 2, "too many elements to move"));
        }
        if t > i64::MAX - (e - f) {
            return Err(vm.arg_error(&a, 3, "destination wrap around"));
        }
        let count = (e - f) as u64 + 1;
        vm.charge_steps((count / 16) as usize)?;
        if t > e || t <= f || src != dst {
            for i in 0..count as i64 {
                let v = vm.raw_get(src, Value::Int(f + i));
                vm.raw_set(dst, Value::Int(t + i), v)?;
            }
        } else {
            for i in (0..count as i64).rev() {
                let v = vm.raw_get(src, Value::Int(f + i));
                vm.raw_set(dst, Value::Int(t + i), v)?;
            }
        }
    }
    vm.ret(&a, &[Value::Table(dst)])
}

fn join(vm: &mut Vm, a: &Args, t: TableRef, sep: &[u8], i: i64, j: i64) -> Result<Flow, RtError> {
    let mut out = Vec::new();
    let mut k = i;
    while k <= j {
        let v = vm.raw_get(t, Value::Int(k));
        match v {
            Value::Str(s) => out.extend_from_slice(vm.heap.bytes(s)),
            Value::Int(_) | Value::Float(_) => {
                out.extend_from_slice(&vm.tostring_basic(v).unwrap_or_default())
            }
            other => {
                let t = vm.type_name_of(other);
                return Err(vm.rt_msg(format!(
                    "invalid value ({t}) at index {k} in table for 'concat'"
                )));
            }
        }
        if k != j {
            out.extend_from_slice(sep);
        }
        vm.check_room(out.capacity())?;
        if k == i64::MAX {
            break;
        }
        k += 1;
    }
    vm.charge_bytes(out.len())?;
    // Saturated: an empty range from one end of the integers to the other
    // (`maxinteger` to `mininteger`) has a difference no integer holds.
    vm.charge_steps(j.saturating_sub(i).max(0) as usize / 64)?;
    let s = Value::Str(vm.heap.new_str_vec(out)?);
    vm.ret(a, &[s])
}

fn concat(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    check_tab(vm, &a, 0, TAB_R | TAB_L)?;
    let sep = vm
        .opt_str(&a, 1)?
        .unwrap_or_else(|| std::rc::Rc::from(&b""[..]));
    let i = vm.opt_int(&a, 2, 1)?;
    if !vm.arg(&a, 3).is_nil() {
        vm.check_int(&a, 3)?;
    }
    let Some(t) = plain(vm, vm.arg(&a, 0)) else {
        return to_lua(vm, &a);
    };
    let j = if vm.arg(&a, 3).is_nil() {
        vm.raw_len(t)
    } else {
        vm.check_int(&a, 3)?
    };
    join(vm, &a, t, &sep, i, j)
}

fn unpack(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // As C Lua: no check of the first argument, only of the positions.
    let i = vm.opt_int(&a, 1, 1)?;
    if !vm.arg(&a, 2).is_nil() {
        vm.check_int(&a, 2)?;
    }
    let Some(t) = plain(vm, vm.arg(&a, 0)) else {
        if vm.arg(&a, 0).is_nil() && vm.arg(&a, 2).is_nil() {
            // Raised inside a library function: no position, as in C Lua.
            return Err(RtError::msg("attempt to get length of a nil value".into()));
        }
        return to_lua(vm, &a);
    };
    let j = if vm.arg(&a, 2).is_nil() {
        vm.raw_len(t)
    } else {
        vm.check_int(&a, 2)?
    };
    if i > j {
        return Ok(Flow::Return(0));
    }
    let n = (j as i128 - i as i128 + 1) as u128;
    if n >= 1_000_000 {
        return Err(vm.rt_msg("too many results to unpack"));
    }
    let n = n as usize;
    vm.ensure_stack(a.base + n + 1)?;
    vm.charge_steps(n / 16)?;
    for k in 0..n {
        vm.stack[a.base + k] = vm.raw_get(t, Value::Int(i + k as i64));
    }
    Ok(Flow::Return(n))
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
        let mut items: Vec<Value> = (1..=n).map(|i| vm.raw_get(t, Value::Int(i))).collect();
        let numbers = items.iter().all(|v| match v {
            Value::Int(_) => true,
            Value::Float(f) => !f.is_nan(),
            _ => false,
        });
        let strings = items.iter().all(|v| matches!(v, Value::Str(_)));
        if numbers || strings {
            vm.charge_steps(
                items.len() * (64 - (items.len() as u64).leading_zeros() as usize) / 4,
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
