//! `string.find`, `match`, `gmatch` and `gsub` (manual §6.4.1).

use super::LibCont;
use super::base::{Lookup, lookup};
use super::pattern::{Capture, Matcher, PatError, SPECIALS, first_byte};
use crate::heap::{HeldStr, Native, NativeKind};
use crate::value::*;
use crate::vm::{Args, Cont, Flow, Request, RtError, Vm};

fn pattern_error(vm: &Vm, e: PatError) -> RtError {
    match e {
        PatError::Bad(msg) => vm.rt_msg(msg),
        PatError::Steps => RtError::steps(),
    }
}

/// A start position: negative counts from the end.
fn start_pos(i: i64, len: usize) -> usize {
    let len = len as i64;
    if i > 0 {
        i as usize
    } else if i == 0 || i < -len {
        1
    } else {
        (len + i + 1) as usize
    }
}

#[inline]
fn capture_value(vm: &mut Vm, m: &Matcher, i: usize, s: usize, e: usize) -> Result<Value, RtError> {
    match m
        .get_capture(i, s, e)
        .map_err(|err| pattern_error(vm, err))?
    {
        Capture::Str(bytes) => vm.new_string(bytes),
        Capture::Position(n) => Ok(Value::Int(n as i64)),
    }
}

/// Puts the captures of a match from slot `at`: the whole match when there
/// are none and `whole` says so. Returns how many.
fn put_captures(
    vm: &mut Vm,
    m: &Matcher,
    s: usize,
    e: usize,
    at: usize,
    whole: bool,
) -> Result<usize, RtError> {
    let n = if m.level == 0 && whole { 1 } else { m.level };
    vm.ensure_stack(at + n + 1)?;
    for i in 0..n {
        let v = capture_value(vm, m, i, s, e)?;
        vm.stack[at + i] = v;
    }
    Ok(n)
}

/// Where a pattern starts: past a `^`, which anchors it.
fn anchored(pat: &[u8]) -> (bool, usize) {
    if pat.first() == Some(&b'^') {
        (true, 1)
    } else {
        (false, 0)
    }
}

fn find_aux(vm: &mut Vm, a: Args, find: bool) -> Result<Flow, RtError> {
    let src = vm.check_str(&a, 0)?;
    let pat = vm.check_str(&a, 1)?;
    let init = start_pos(vm.opt_int(&a, 2, 1)?, src.len());
    if init > src.len() + 1 {
        return vm.ret(&a, &[Value::Nil]);
    }
    if find && (vm.arg(&a, 3).truthy() || !pat.iter().any(|c| SPECIALS.contains(c))) {
        // A plain search.
        let hay = &src[init - 1..];
        let found = if pat.is_empty() {
            Some(0)
        } else {
            let mut budget = vm.step_budget();
            let found = plain_find(hay, &pat, &mut budget);
            vm.set_step_budget(budget);
            found.ok_or_else(RtError::steps)?
        };
        return match found {
            Some(i) => {
                let start = (init + i) as i64;
                vm.ret(
                    &a,
                    &[Value::Int(start), Value::Int(start + pat.len() as i64 - 1)],
                )
            }
            None => vm.ret(&a, &[Value::Nil]),
        };
    }
    let (anchor, p0) = anchored(&pat);
    let first = if anchor { None } else { first_byte(&pat, p0) };
    let mut m = Matcher::new(&src, &pat, vm.step_budget());
    let mut s1 = init - 1;
    loop {
        if let Some(b) = first {
            s1 = m.skip_to(s1, b);
            if s1 >= src.len() {
                vm.set_step_budget(m.budget);
                break;
            }
        }
        m.reset();
        let r = m.do_match(s1, p0);
        vm.set_step_budget(m.budget);
        if let Some(e) = r.map_err(|e| pattern_error(vm, e))? {
            if find {
                vm.stack[a.base] = Value::Int(s1 as i64 + 1);
                vm.stack[a.base + 1] = Value::Int(e as i64);
                let n = put_captures(vm, &m, s1, e, a.base + 2, false)?;
                return Ok(Flow::Return(n + 2));
            }
            let n = put_captures(vm, &m, s1, e, a.base, true)?;
            return Ok(Flow::Return(n));
        }
        s1 += 1;
        if anchor || s1 > src.len() {
            break;
        }
    }
    vm.ret(&a, &[Value::Nil])
}

pub(super) fn find(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    find_aux(vm, a, true)
}

pub(super) fn match_(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    find_aux(vm, a, false)
}

/// A string value for an argument that may be a number.
fn string_value(vm: &mut Vm, a: &Args, i: usize) -> Result<Value, RtError> {
    match vm.arg(a, i) {
        v @ Value::Str(_) => Ok(v),
        _ => {
            let bytes = vm.check_str(a, i)?;
            Ok(Value::Str(vm.heap.new_str(&bytes)?))
        }
    }
}

pub(super) fn gmatch(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = string_value(vm, &a, 0)?;
    let p = string_value(vm, &a, 1)?;
    let Value::Str(sr) = s else {
        return Err(RtError::memory());
    };
    let len = vm.heap.str(sr).len();
    // A start past the end goes beyond the last position, where not even
    // an empty match is found.
    let mut init = start_pos(vm.opt_int(&a, 2, 1)?, len) - 1;
    if init > len {
        init = len + 1;
    }
    // The iterator keeps the subject, the pattern, where to go on, and
    // where the last match ended (-1: none yet).
    let iter = vm.heap.new_native(Native {
        kind: NativeKind::Builtin(gmatch_next),
        upvals: Box::new([s, p, Value::Int(init as i64), Value::Int(-1)]),
        // C Lua's has the subject, the pattern and its state, a userdata
        // moonlet has no counterpart of: the first two show.
        shown: 2,
        name: std::borrow::Cow::Borrowed("gmatch iterator"),
    })?;
    vm.ret(&a, &[Value::Native(iter)])
}

fn gmatch_next(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let up = vm.heap.native(a.func).upvals.to_vec();
    let (Value::Str(sr), Value::Str(pr), Value::Int(pos), Value::Int(last)) =
        (up[0], up[1], up[2], up[3])
    else {
        return vm.ret(&a, &[Value::Nil]);
    };
    let (src, pat) = (vm.heap.str(sr).held(), vm.heap.str(pr).held());
    // Read through once: the loop indexes them at every byte.
    let (src, pat): (&[u8], &[u8]) = (&src, &pat);
    let mut m = Matcher::new(src, pat, vm.step_budget());
    let first = first_byte(pat, 0);
    let mut s1 = pos as usize;
    while s1 <= src.len() {
        if let Some(b) = first {
            s1 = m.skip_to(s1, b);
            if s1 >= src.len() {
                vm.set_step_budget(m.budget);
                break;
            }
        }
        m.reset();
        let r = m.do_match(s1, 0);
        vm.set_step_budget(m.budget);
        if let Some(e) = r.map_err(|err| pattern_error(vm, err))?
            && e as i64 != last
        {
            let upvals = &mut vm.heap.native_mut(a.func).upvals;
            upvals[2] = Value::Int(e as i64);
            upvals[3] = Value::Int(e as i64);
            let n = put_captures(vm, &m, s1, e, a.base, true)?;
            return Ok(Flow::Return(n));
        }
        s1 += 1;
    }
    vm.heap.native_mut(a.func).upvals[2] = Value::Int(src.len() as i64 + 1);
    vm.ret(&a, &[Value::Nil])
}

/// The state of a `gsub` while a replacement function or `__index` runs.
#[derive(Clone, Debug)]
pub(crate) struct Gsub {
    src: HeldStr,
    pat: HeldStr,
    repl: Value,
    anchor: bool,
    p0: usize,
    /// Where matching goes on.
    pos: usize,
    /// Where the last match ended, so an empty match there is not taken
    /// again.
    last: Option<usize>,
    n: i64,
    max_n: i64,
    out: Vec<u8>,
    /// Whether any replacement changed something; if none did, the
    /// subject itself is returned.
    changed: bool,
    /// The match being replaced while a call runs.
    pending: (usize, usize),
    /// Where the calls go: above the arguments.
    at: usize,
}

impl Gsub {
    pub(crate) fn values(&self, out: &mut Vec<Value>) {
        out.push(self.repl);
    }
}

pub(super) fn gsub(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let src = vm.check_str(&a, 0)?;
    let pat = vm.check_str(&a, 1)?;
    let repl = vm.arg(&a, 2);
    // As C Lua: the count is checked before the replacement's type.
    let max_n = vm.opt_int(&a, 3, src.len() as i64 + 1)?;
    if !matches!(
        repl,
        Value::Str(_)
            | Value::Int(_)
            | Value::Float(_)
            | Value::Table(_)
            | Value::Closure(_)
            | Value::Native(_)
    ) {
        return Err(vm.type_error(&a, 2, "string/function/table"));
    }
    let (anchor, p0) = anchored(&pat);
    let state = Gsub {
        src,
        pat,
        repl,
        anchor,
        p0,
        pos: 0,
        last: None,
        n: 0,
        max_n,
        out: Vec::new(),
        changed: false,
        pending: (0, 0),
        at: a.base + a.n.max(4),
    };
    run(vm, a.base, Box::new(state))
}

/// Adds a replacement string with `%0`..`%9` and `%%` for the match from
/// `s` to `e`.
fn add_string(
    vm: &mut Vm,
    st: &mut Gsub,
    m: &Matcher,
    repl: &[u8],
    s: usize,
    e: usize,
) -> Result<(), RtError> {
    st.changed = true;
    let mut i = 0;
    while i < repl.len() {
        let c = repl[i];
        i += 1;
        if c != b'%' {
            st.out.push(c);
            continue;
        }
        let Some(&d) = repl.get(i) else {
            return Err(vm.rt_msg("invalid use of '%' in replacement string"));
        };
        i += 1;
        if d == b'%' {
            st.out.push(b'%');
        } else if d == b'0' {
            st.out.extend_from_slice(&st.src[s..e]);
        } else if d.is_ascii_digit() {
            match m
                .get_capture((d - b'1') as usize, s, e)
                .map_err(|err| pattern_error(vm, err))?
            {
                Capture::Str(bytes) => st.out.extend_from_slice(bytes),
                Capture::Position(n) => st.out.extend_from_slice(n.to_string().as_bytes()),
            }
        } else {
            return Err(vm.rt_msg("invalid use of '%' in replacement string"));
        }
    }
    Ok(())
}

/// Adds what a replacement function or table gave for the match from `s`
/// to `e`: false or nil keeps the match.
fn add_result(vm: &mut Vm, st: &mut Gsub, v: Value, s: usize, e: usize) -> Result<(), RtError> {
    match v {
        Value::Nil | Value::Bool(false) => st.out.extend_from_slice(&st.src[s..e]),
        Value::Str(r) => {
            st.changed = true;
            st.out.extend_from_slice(vm.heap.bytes(r));
        }
        Value::Int(_) | Value::Float(_) => {
            st.changed = true;
            st.out
                .extend_from_slice(&vm.tostring_basic(v).unwrap_or_default());
        }
        other => {
            let t = vm.type_name_of(other);
            return Err(vm.rt_msg(format!("invalid replacement value (a {t})")));
        }
    }
    Ok(())
}

fn run(vm: &mut Vm, base: usize, mut st: Box<Gsub>) -> Result<Flow, RtError> {
    let (src, pat) = (st.src.clone(), st.pat.clone());
    // Read through once: the loop indexes them at every byte.
    let (src, pat): (&[u8], &[u8]) = (&src, &pat);
    let first = if st.anchor {
        None
    } else {
        first_byte(pat, st.p0)
    };
    while st.n < st.max_n {
        let mut m = Matcher::new(src, pat, vm.step_budget());
        if let Some(b) = first {
            // The bytes before the next place a match can start are kept.
            let next = m.skip_to(st.pos, b);
            st.out.extend_from_slice(&src[st.pos..next]);
            st.pos = next;
            if st.pos >= src.len() {
                vm.set_step_budget(m.budget);
                break;
            }
        }
        let r = m.do_match(st.pos, st.p0);
        vm.set_step_budget(m.budget);
        match r.map_err(|err| pattern_error(vm, err))? {
            Some(e) if Some(e) != st.last => {
                st.n += 1;
                let s = st.pos;
                match st.repl {
                    Value::Str(r) => {
                        let repl = vm.heap.str(r).held();
                        add_string(vm, &mut st, &m, &repl, s, e)?;
                    }
                    v @ (Value::Int(_) | Value::Float(_)) => {
                        let repl = vm.tostring_basic(v).unwrap_or_default();
                        add_string(vm, &mut st, &m, &repl, s, e)?;
                    }
                    Value::Table(t) => {
                        let key = capture_value(vm, &m, 0, s, e)?;
                        match lookup(vm, Value::Table(t), key)? {
                            Lookup::Value(v) => add_result(vm, &mut st, v, s, e)?,
                            Lookup::Call(h, obj) => {
                                let at = st.at;
                                vm.ensure_stack(at + 4)?;
                                vm.stack[at] = h;
                                vm.stack[at + 1] = obj;
                                vm.stack[at + 2] = key;
                                st.pending = (s, e);
                                return Ok(vm.ask(Request::Call {
                                    at,
                                    nargs: 2,
                                    then: Cont::Lib(Box::new(LibCont::Gsub(st))),
                                }));
                            }
                        }
                    }
                    f => {
                        // A function: called with the captures.
                        let at = st.at;
                        vm.ensure_stack(at + 1)?;
                        vm.stack[at] = f;
                        let n = put_captures(vm, &m, s, e, at + 1, true)?;
                        st.pending = (s, e);
                        return Ok(vm.ask(Request::Call {
                            at,
                            nargs: n,
                            then: Cont::Lib(Box::new(LibCont::Gsub(st))),
                        }));
                    }
                }
                st.pos = e;
                st.last = Some(e);
            }
            _ => {
                if st.pos < src.len() {
                    st.out.push(src[st.pos]);
                    st.pos += 1;
                } else {
                    break;
                }
            }
        }
        vm.check_room(st.out.capacity())?;
        if st.anchor {
            break;
        }
    }
    finish(vm, base, &mut st)
}

fn finish(vm: &mut Vm, base: usize, st: &mut Gsub) -> Result<Flow, RtError> {
    // Nothing changed: the subject itself, as C Lua returns it.
    if !st.changed
        && let Value::Str(_) = vm.stack[base]
    {
        vm.stack[base + 1] = Value::Int(st.n);
        return Ok(Flow::Return(2));
    }
    let rest = st.src[st.pos.min(st.src.len())..].to_vec();
    st.out.extend_from_slice(&rest);
    vm.check_room(st.out.capacity())?;
    vm.charge_bytes(st.out.len())?;
    let n = st.n;
    let s = Value::Str(vm.heap.new_str_vec(std::mem::take(&mut st.out))?);
    vm.ensure_stack(base + 2)?;
    vm.stack[base] = s;
    vm.stack[base + 1] = Value::Int(n);
    Ok(Flow::Return(2))
}

/// Goes on with a `gsub` after its replacement call returned.
pub(crate) fn gsub_resume(
    vm: &mut Vm,
    base: usize,
    at: usize,
    n: usize,
    mut st: Box<Gsub>,
) -> Result<Flow, RtError> {
    let v = if n > 0 { vm.stack[at] } else { Value::Nil };
    let (s, e) = st.pending;
    add_result(vm, &mut st, v, s, e)?;
    st.pos = e;
    st.last = Some(e);
    if st.anchor {
        return finish(vm, base, &mut st);
    }
    run(vm, base, st)
}

/// Where `pat` (not empty) first is in `hay`: each place its first byte
/// is, compared from there. Charged from `budget` as the pattern matcher
/// is, a step per 8 bytes passed over or compared, so a search that
/// compares long prefixes over and over stops at the step limit as it
/// goes. None when the budget runs out.
fn plain_find(hay: &[u8], pat: &[u8], budget: &mut i64) -> Option<Option<usize>> {
    let Some(last) = hay.len().checked_sub(pat.len()) else {
        return Some(None);
    };
    let (first, rest) = (pat[0], &pat[1..]);
    let mut i = 0;
    while i <= last {
        let Some(d) = hay[i..=last].iter().position(|&b| b == first) else {
            *budget -= ((last + 1 - i) / 8) as i64;
            break;
        };
        i += d;
        let same = rest
            .iter()
            .zip(&hay[i + 1..])
            .take_while(|(p, h)| p == h)
            .count();
        *budget -= ((d + same) / 8 + 1) as i64;
        if *budget < 0 {
            return None;
        }
        if same == rest.len() {
            return Some(Some(i));
        }
        i += 1;
    }
    (*budget >= 0).then_some(None)
}
