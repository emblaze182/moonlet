//! The utf8 library (manual §6.5). Code points go up to 2^31 - 1 with the
//! six-byte extension of UTF-8; strict decoding (the default) refuses
//! surrogates and values above U+10FFFF, as the manual says.

use super::Bytes;
use super::{new_lib, set_field};
use crate::heap::{Native, NativeKind};
use crate::lexer::utf8_encode;
use crate::value::*;
use crate::vm::{Args, Builtin, Flow, RtError, Vm};
use std::borrow::Cow;

const MAX_UNICODE: u32 = 0x10FFFF;
const MAX_UTF: u32 = 0x7FFF_FFFF;
const INVALID: &str = "invalid UTF-8 code";

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    let funcs: [(&'static str, Builtin); 5] = [
        ("char", char),
        ("codepoint", codepoint),
        ("len", len),
        ("offset", offset),
        ("codes", codes),
    ];
    let lib = new_lib(vm, "utf8", &funcs)?;
    let pattern = vm.new_string(b"[\0-\x7F\xC2-\xFD][\x80-\xBF]*")?;
    set_field(vm, lib, "charpattern", pattern)?;
    Ok(())
}

/// The byte at `i`, or 0 past the end (C reads the terminating zero).
fn at(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

fn is_cont(s: &[u8], i: usize) -> bool {
    at(s, i) & 0xC0 == 0x80
}

/// Decodes the character at `i`: its code point and where the next one
/// starts, or `None` if it is not valid.
fn decode(s: &[u8], i: usize, strict: bool) -> Option<(u32, usize)> {
    const LIMITS: [u32; 6] = [u32::MAX, 0x80, 0x800, 0x10000, 0x20_0000, 0x400_0000];
    let mut c = u32::from(at(s, i));
    let mut res: u32 = 0;
    let mut count = 0usize;
    if c < 0x80 {
        res = c;
    } else {
        while c & 0x40 != 0 {
            count += 1;
            let cc = u32::from(at(s, i + count));
            if cc & 0xC0 != 0x80 {
                return None;
            }
            res = (res << 6) | (cc & 0x3F);
            c <<= 1;
        }
        if count > 5 {
            return None;
        }
        res |= (c & 0x7F) << (count * 5);
        if res > MAX_UTF || res < LIMITS[count] {
            return None;
        }
    }
    if strict && (res > MAX_UNICODE || (0xD800..=0xDFFF).contains(&res)) {
        return None;
    }
    Some((res, i + count + 1))
}

/// A position relative to the string: negative counts from the end.
fn posrelat(pos: i64, len: usize) -> i64 {
    if pos >= 0 {
        pos
    } else if pos.unsigned_abs() > len as u64 {
        0
    } else {
        len as i64 + pos + 1
    }
}

fn char(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let mut out = Bytes::default();
    for i in 0..a.n {
        let code = vm.check_int(&a, i)? as u64;
        if code > u64::from(MAX_UTF) {
            return Err(vm.arg_error(&a, i, "value out of range"));
        }
        out.reserve(vm, 6)?;
        utf8_encode(code as u32, &mut out.data);
    }
    let s = vm.new_string(&out)?;
    vm.ret(&a, &[s])
}

fn codepoint(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    let posi = posrelat(vm.opt_int(&a, 1, 1)?, s.len());
    let pose = posrelat(vm.opt_int(&a, 2, posi)?, s.len());
    let strict = !vm.arg(&a, 3).truthy();
    if posi < 1 {
        return Err(vm.arg_error(&a, 1, "out of bounds"));
    }
    if pose > s.len() as i64 {
        return Err(vm.arg_error(&a, 2, "out of bounds"));
    }
    if posi > pose {
        return Ok(Flow::Return(0));
    }
    if pose - posi >= i64::from(i32::MAX) {
        return Err(vm.rt_msg("string slice too long"));
    }
    let end = pose as usize;
    let mut i = posi as usize - 1;
    let mut n = 0;
    vm.ensure_stack(a.base + (end - i) + 1)?;
    while i < end {
        let Some((code, next)) = decode(&s, i, strict) else {
            return Err(vm.rt_msg(INVALID));
        };
        vm.stack[a.base + n] = Value::Int(i64::from(code));
        n += 1;
        i = next;
    }
    Ok(Flow::Return(n))
}

fn len(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    let mut posi = posrelat(vm.opt_int(&a, 1, 1)?, s.len());
    let mut posj = posrelat(vm.opt_int(&a, 2, -1)?, s.len());
    let strict = !vm.arg(&a, 3).truthy();
    posi -= 1;
    if posi < 0 || posi > s.len() as i64 {
        return Err(vm.arg_error(&a, 1, "initial position out of bounds"));
    }
    posj -= 1;
    if posj >= s.len() as i64 {
        return Err(vm.arg_error(&a, 2, "final position out of bounds"));
    }
    vm.charge_scan(s.len())?;
    let mut n = 0i64;
    while posi <= posj {
        match decode(&s, posi as usize, strict) {
            Some((_, next)) => {
                posi = next as i64;
                n += 1;
            }
            None => return vm.ret(&a, &[Value::Nil, Value::Int(posi + 1)]),
        }
    }
    vm.ret(&a, &[Value::Int(n)])
}

fn offset(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    let len = s.len() as i64;
    let mut n = vm.check_int(&a, 1)?;
    let default = if n >= 0 { 1 } else { len + 1 };
    let mut posi = posrelat(vm.opt_int(&a, 2, default)?, s.len());
    posi -= 1;
    if posi < 0 || posi > len {
        return Err(vm.arg_error(&a, 2, "position out of bounds"));
    }
    vm.charge_scan(s.len())?;
    let cont = |p: i64| is_cont(&s, p as usize);
    if n == 0 {
        while posi > 0 && cont(posi) {
            posi -= 1;
        }
    } else {
        if cont(posi) {
            return Err(vm.rt_msg("initial position is a continuation byte"));
        }
        if n < 0 {
            while n < 0 && posi > 0 {
                posi -= 1;
                while posi > 0 && cont(posi) {
                    posi -= 1;
                }
                n += 1;
            }
        } else {
            n -= 1;
            while n > 0 && posi < len {
                posi += 1;
                while cont(posi) {
                    posi += 1;
                }
                n -= 1;
            }
        }
    }
    if n == 0 {
        vm.ret(&a, &[Value::Int(posi + 1)])
    } else {
        vm.ret(&a, &[Value::Nil])
    }
}

fn codes(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let strict = !vm.arg(&a, 1).truthy();
    let s = vm.check_str(&a, 0)?;
    if is_cont(&s, 0) {
        return Err(vm.arg_error(&a, 0, INVALID));
    }
    let subject = match vm.arg(&a, 0) {
        v @ Value::Str(_) => v,
        _ => Value::Str(vm.heap.new_str(&s)?),
    };
    let f: Builtin = if strict { codes_strict } else { codes_lax };
    let iter = vm.heap.new_native(Native {
        kind: NativeKind::Builtin(f),
        upvals: Box::new([]),
        shown: 0,
        name: Cow::Borrowed("for iterator"),
    })?;
    vm.ret(&a, &[Value::Native(iter), subject, Value::Int(0)])
}

fn codes_next(vm: &mut Vm, a: Args, strict: bool) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    let mut n = match vm.arg(&a, 1) {
        Value::Int(i) => i as u64,
        _ => 0,
    } as usize;
    if n < s.len() {
        while is_cont(&s, n) {
            n += 1;
        }
    }
    if n >= s.len() {
        return Ok(Flow::Return(0));
    }
    match decode(&s, n, strict) {
        Some((code, next)) if !is_cont(&s, next) => {
            vm.ret(&a, &[Value::Int(n as i64 + 1), Value::Int(i64::from(code))])
        }
        _ => Err(vm.rt_msg(INVALID)),
    }
}

fn codes_strict(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    codes_next(vm, a, true)
}

fn codes_lax(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    codes_next(vm, a, false)
}
