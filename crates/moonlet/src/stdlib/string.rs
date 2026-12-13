//! The string library (manual §6.4): what stage 1 needs. Patterns,
//! `pack` and `unpack` come in stage 2.

use super::base::plain_tostring;
use super::{new_lib, set_field};
use crate::heap::HeldStr;
use crate::number::{format_e, format_f, format_g_alt};
use crate::proto::ArithOp;
use crate::value::*;
use crate::vm::{Args, Builtin, Cont, Flow, Request, RtError, Vm};

/// The longest string the library builds.
const MAX_STRING: usize = i32::MAX as usize;

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    let funcs: [(&'static str, Builtin); 16] = [
        ("pack", super::pack::pack),
        ("unpack", super::pack::unpack),
        ("packsize", super::pack::packsize),
        ("find", super::strfind::find),
        ("match", super::strfind::match_),
        ("gmatch", super::strfind::gmatch),
        ("gsub", super::strfind::gsub),
        ("len", len),
        ("sub", sub),
        ("upper", upper),
        ("lower", lower),
        ("rep", rep),
        ("reverse", reverse),
        ("byte", byte),
        ("char", char),
        ("format", format),
    ];
    let lib = new_lib(vm, "string", &funcs)?;
    // Strings index the library, and do arithmetic by converting to
    // numbers (§3.4.3), through their metatable.
    let meta = vm.heap.new_table(0, 10)?;
    set_field(vm, meta, "__index", Value::Table(lib))?;
    let arith: [(&'static str, Builtin); 8] = [
        ("__add", mm_add),
        ("__sub", mm_sub),
        ("__mul", mm_mul),
        ("__div", mm_div),
        ("__mod", mm_mod),
        ("__pow", mm_pow),
        ("__idiv", mm_idiv),
        ("__unm", mm_unm),
    ];
    for (name, f) in arith {
        let v = vm.builtin(name, f)?;
        set_field(vm, meta, name, v)?;
    }
    vm.string_meta = Some(meta);
    Ok(())
}

// ---- arithmetic on strings ----

fn to_num(vm: &Vm, v: Value) -> Option<Value> {
    vm.to_number(v)
}

fn string_arith(vm: &mut Vm, a: Args, op: ArithOp, name: &str) -> Result<Flow, RtError> {
    let (x, y) = (vm.arg(&a, 0), vm.arg(&a, 1));
    if let (Some(p), Some(q)) = (to_num(vm, x), to_num(vm, y))
        && let Some(v) = vm.arith_value_from(op, p, q, false)?
    {
        return vm.ret(&a, &[v]);
    }
    // The other operand may have the metamethod.
    let event = vm.new_string(op.event().as_bytes())?;
    let Value::Str(event) = event else {
        return Err(RtError::memory());
    };
    if !matches!(y, Value::Str(_)) {
        let h = vm.metamethod(y, event);
        if !h.is_nil() {
            let at = a.base + a.n;
            vm.stack[at] = h;
            vm.stack[at + 1] = x;
            vm.stack[at + 2] = y;
            return Ok(vm.ask(Request::Call {
                at,
                nargs: 2,
                then: Cont::Lib(super::LibCont::Truncate(1)),
            }));
        }
    }
    Err(vm.rt_msg(format!(
        "attempt to {name} a '{}' with a '{}'",
        vm.type_name_of(x),
        vm.type_name_of(y)
    )))
}

fn mm_add(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::Add, "add")
}
fn mm_sub(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::Sub, "sub")
}
fn mm_mul(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::Mul, "mul")
}
fn mm_div(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::Div, "div")
}
fn mm_mod(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::Mod, "mod")
}
fn mm_pow(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::Pow, "pow")
}
fn mm_idiv(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    string_arith(vm, a, ArithOp::IDiv, "idiv")
}
fn mm_unm(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let x = vm.arg(&a, 0);
    match to_num(vm, x) {
        Some(Value::Int(i)) => vm.ret(&a, &[Value::Int(i.wrapping_neg())]),
        Some(Value::Float(f)) => vm.ret(&a, &[Value::Float(-f)]),
        _ => {
            let t = vm.type_name_of(x);
            Err(vm.rt_msg(format!("attempt to unm a '{t}' with a '{t}'")))
        }
    }
}

// ---- positions ----

/// A start position: negative counts from the end, and out of range
/// clips to the string.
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

/// An end position.
fn end_pos(j: i64, len: usize) -> usize {
    let l = len as i64;
    if j > l {
        len
    } else if j >= 0 {
        j as usize
    } else if j < -l {
        0
    } else {
        (l + j + 1) as usize
    }
}

#[inline]
fn str_result(vm: &mut Vm, a: &Args, bytes: &[u8]) -> Result<Flow, RtError> {
    let s = vm.new_string(bytes)?;
    vm.ret(a, &[s])
}

fn len(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    vm.ret(&a, &[Value::Int(s.len() as i64)])
}

fn sub(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    let i = start_pos(vm.check_int(&a, 1)?, s.len());
    let j = end_pos(vm.opt_int(&a, 2, -1)?, s.len());
    if i > j {
        return str_result(vm, &a, b"");
    }
    str_result(vm, &a, &s[i - 1..j])
}

fn upper(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    vm.charge_bytes(s.len())?;
    str_result(vm, &a, &s.to_ascii_uppercase())
}

fn lower(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    vm.charge_bytes(s.len())?;
    str_result(vm, &a, &s.to_ascii_lowercase())
}

fn reverse(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    vm.charge_bytes(s.len())?;
    let r: Vec<u8> = s.iter().rev().copied().collect();
    str_result(vm, &a, &r)
}

fn rep(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    let n = vm.check_int(&a, 1)?;
    let sep = vm.opt_str(&a, 2)?.unwrap_or_else(|| HeldStr::new(b""));
    if n <= 0 || (s.is_empty() && sep.is_empty()) {
        return str_result(vm, &a, b"");
    }
    let n = n as u64;
    // C Lua's check: the piece and separator times n must fit.
    let piece = s.len() as u64 + sep.len() as u64;
    if piece > MAX_STRING as u64 / n {
        return Err(vm.rt_msg("resulting string too large"));
    }
    let total = s.len() as u64 * n + sep.len() as u64 * (n - 1);
    let total = total as usize;
    // The memory limit and the step limit both see the size first.
    vm.check_room(total)?;
    vm.charge_bytes(total)?;
    // The first copy, then the rest (separator and copy) doubled at a
    // time: as fast as copying memory, whatever the piece's length.
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&s);
    if n > 1 {
        out.extend_from_slice(&sep);
        out.extend_from_slice(&s);
        while out.len() < total {
            let have = out.len() - s.len();
            let take = have.min(total - out.len());
            out.extend_from_within(s.len()..s.len() + take);
        }
    }
    let v = Value::Str(vm.heap.new_str_vec(out)?);
    vm.ret(&a, &[v])
}

fn byte(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let s = vm.check_str(&a, 0)?;
    // The end defaults to the start as given, before it is adjusted.
    let given = vm.opt_int(&a, 1, 1)?;
    let i = start_pos(given, s.len());
    let j = end_pos(vm.opt_int(&a, 2, given)?, s.len());
    if i > j {
        return Ok(Flow::Return(0));
    }
    let n = j - i + 1;
    if n >= i32::MAX as usize {
        return Err(vm.rt_msg("string slice too long"));
    }
    vm.ensure_stack(a.base + n + 1)?;
    for k in 0..n {
        vm.stack[a.base + k] = Value::Int(i64::from(s[i - 1 + k]));
    }
    Ok(Flow::Return(n))
}

fn char(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let mut out = Vec::with_capacity(a.n);
    for i in 0..a.n {
        let c = vm.check_int(&a, i)?;
        if !(0..=255).contains(&c) {
            return Err(vm.arg_error(&a, i, "value out of range"));
        }
        out.push(c as u8);
    }
    str_result(vm, &a, &out)
}

// ---- format ----

struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

/// Pads `body`, whose sign and prefix are `head`, to the spec's width.
fn pad(spec: &Spec, head: &str, body: &str, numeric: bool) -> String {
    let len = head.len() + body.len();
    if len >= spec.width {
        return format!("{head}{body}");
    }
    let fill = spec.width - len;
    if spec.left {
        format!("{head}{body}{}", " ".repeat(fill))
    } else if spec.zero && numeric {
        format!("{head}{}{body}", "0".repeat(fill))
    } else {
        format!("{}{head}{body}", " ".repeat(fill))
    }
}

fn sign(spec: &Spec, negative: bool) -> &'static str {
    if negative {
        "-"
    } else if spec.plus {
        "+"
    } else if spec.space {
        " "
    } else {
        ""
    }
}

/// C's `%a`: a hexadecimal float, as glibc writes it.
pub(crate) fn format_hex_float(f: f64, precision: Option<usize>, upper: bool, alt: bool) -> String {
    let bits = f.abs().to_bits();
    let exp_bits = (bits >> 52) as i64;
    let mut mantissa = bits & ((1 << 52) - 1);
    let (mut lead, exp) = if exp_bits == 0 {
        if mantissa == 0 {
            (0u64, 0i64)
        } else {
            (0, -1022)
        }
    } else {
        (1, exp_bits - 1023)
    };
    let mut digits = 13usize;
    if let Some(p) = precision {
        if p < 13 {
            // Round to p hex digits, half to even.
            let drop = (13 - p) * 4;
            let full = (lead << 52) | mantissa;
            let rem = full & ((1u64 << drop) - 1);
            let half = 1u64 << (drop - 1);
            let mut kept = full >> drop;
            if rem > half || (rem == half && kept & 1 == 1) {
                kept += 1;
            }
            let full = kept << drop;
            lead = full >> 52;
            mantissa = full & ((1 << 52) - 1);
        }
        digits = p;
    }
    let mut hex = format!("{mantissa:013x}");
    if precision.is_none() {
        while hex.ends_with('0') {
            hex.pop();
        }
    } else if digits > 13 {
        hex.push_str(&"0".repeat(digits - 13));
    } else {
        hex.truncate(digits);
    }
    let dot = if !hex.is_empty() || alt { "." } else { "" };
    let text = format!("0x{lead}{dot}{hex}p{exp:+}");
    if upper { text.to_uppercase() } else { text }
}

fn non_finite(f: f64, upper: bool) -> String {
    let t = if f.is_nan() { "nan" } else { "inf" };
    if upper {
        t.to_uppercase()
    } else {
        t.to_string()
    }
}

/// `%q` of a string.
fn quote_string(s: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for (i, &c) in s.iter().enumerate() {
        match c {
            b'"' | b'\\' => {
                out.push(b'\\');
                out.push(c);
            }
            b'\n' => out.extend_from_slice(b"\\\n"),
            0 => {
                if s.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
                    out.extend_from_slice(b"\\000");
                } else {
                    out.extend_from_slice(b"\\0");
                }
            }
            c if c < 32 || c == 127 => {
                if s.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
                    out.extend_from_slice(format!("\\{c:03}").as_bytes());
                } else {
                    out.extend_from_slice(format!("\\{c}").as_bytes());
                }
            }
            c => out.push(c),
        }
    }
    out.push(b'"');
}

/// `string.format` waiting for a `__tostring` its `%s` called.
#[derive(Clone, Debug)]
pub(crate) struct FormatState {
    a: Args,
    i: usize,
    arg: usize,
    out: Vec<u8>,
    left: bool,
    width: usize,
    precision: Option<usize>,
}

fn format(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    format_from(vm, a, 0, 0, Vec::new(), &mut None)
}

/// Appends a `%s` result with its width and precision.
fn put_s(out: &mut Vec<u8>, s: &[u8], left: bool, width: usize, precision: Option<usize>) {
    if precision.is_none() && width == 0 {
        out.extend_from_slice(s);
        return;
    }
    let cut = precision.map_or(s.len(), |p| p.min(s.len()));
    let body = &s[..cut];
    let fill = width.saturating_sub(body.len());
    if left {
        out.extend_from_slice(body);
        out.extend(std::iter::repeat_n(b' ', fill));
    } else {
        out.extend(std::iter::repeat_n(b' ', fill));
        out.extend_from_slice(body);
    }
}

/// Goes on with `string.format` after a `__tostring` returned.
pub(crate) fn format_resume(
    vm: &mut Vm,
    at: usize,
    n: usize,
    mut st: Box<FormatState>,
) -> Result<Flow, RtError> {
    let v = if n > 0 { vm.stack[at] } else { Value::Nil };
    let text = match v {
        Value::Str(s) => vm.heap.bytes(s).to_vec(),
        Value::Int(_) | Value::Float(_) => vm.tostring_basic(v).unwrap_or_default(),
        _ => return Err(vm.rt_msg("'__tostring' must return a string")),
    };
    put_s(&mut st.out, &text, st.left, st.width, st.precision);
    let out = std::mem::take(&mut st.out);
    format_from(vm, st.a, st.i, st.arg, out, &mut Some(st))
}

/// Formats from `fmt[i]` on, the arguments up to `arg` used and `out`
/// written. `held`: the box its state waited in, to use again.
fn format_from(
    vm: &mut Vm,
    a: Args,
    mut i: usize,
    mut arg: usize,
    mut out: Vec<u8>,
    held: &mut Option<Box<FormatState>>,
) -> Result<Flow, RtError> {
    let fmt = vm.check_str(&a, 0)?;
    // Read through once: the loop indexes it at every byte.
    let fmt: &[u8] = &fmt;
    // Charged once, not again when it goes on after a `__tostring`.
    if i == 0 {
        vm.charge_scan(fmt.len())?;
    }
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != b'%' {
            out.push(c);
            continue;
        }
        if fmt.get(i) == Some(&b'%') {
            out.push(b'%');
            i += 1;
            continue;
        }
        // As C Lua: a value for the item first, then the item itself.
        if arg + 1 >= a.n {
            return Err(vm.arg_error(&a, arg + 1, "no value"));
        }
        // %[flags][width][.precision]conversion, checked as C Lua does.
        let start = i - 1;
        let span = fmt[i..]
            .iter()
            .take_while(|c| b"-+ #0123456789.".contains(c))
            .count();
        if span + 1 >= 22 {
            return Err(vm.rt_msg("invalid format (too long)"));
        }
        let Some(&conv) = fmt.get(i + span) else {
            let text = String::from_utf8_lossy(&fmt[start..]).into_owned();
            return Err(vm.rt_msg(format!("invalid conversion '{text}' to 'format'")));
        };
        crate::cov::hit(0x666d_7400 | u64::from(conv));
        let form = &fmt[start..i + span + 1];
        let spec_text = String::from_utf8_lossy(form).into_owned();
        // The flags each conversion allows, and whether it takes a precision.
        let (flags, precision_ok): (&[u8], bool) = match conv {
            b'c' | b'p' => (b"-", false),
            b's' => (b"-", true),
            b'd' | b'i' => (b"-+ 0", true),
            b'u' => (b"-0", true),
            b'o' | b'x' | b'X' => (b"-#0", true),
            b'a' | b'A' | b'e' | b'E' | b'f' | b'g' | b'G' => (b"-+ #0", true),
            b'q' => (b"", false),
            _ => return Err(vm.rt_msg(format!("invalid conversion '{spec_text}' to 'format'"))),
        };
        if conv == b'q' && form.len() > 2 {
            return Err(vm.rt_msg("specifier '%q' cannot have modifiers"));
        }
        // Flags, then a width (not starting with 0) and a precision of at
        // most two digits each.
        let body = &form[1..form.len() - 1];
        let mut k = body.iter().take_while(|c| flags.contains(c)).count();
        let two_digits = |k: &mut usize| {
            for _ in 0..2 {
                if body.get(*k).is_some_and(|c| c.is_ascii_digit()) {
                    *k += 1;
                }
            }
        };
        if body.get(k) != Some(&b'0') {
            two_digits(&mut k);
            if body.get(k) == Some(&b'.') && precision_ok {
                k += 1;
                two_digits(&mut k);
            }
        }
        if k != body.len() {
            return Err(vm.rt_msg(format!("invalid conversion specification: '{spec_text}'")));
        }
        let mut spec = Spec {
            left: false,
            plus: false,
            space: false,
            alt: false,
            zero: false,
            width: 0,
            precision: None,
        };
        let mut j = 0;
        while let Some(&f) = body.get(j) {
            match f {
                b'-' => spec.left = true,
                b'+' => spec.plus = true,
                b' ' => spec.space = true,
                b'#' => spec.alt = true,
                b'0' => spec.zero = true,
                _ => break,
            }
            j += 1;
        }
        while let Some(&d) = body.get(j).filter(|d| d.is_ascii_digit()) {
            spec.width = spec.width * 10 + (d - b'0') as usize;
            j += 1;
        }
        if body.get(j) == Some(&b'.') {
            j += 1;
            let mut p = 0;
            while let Some(&d) = body.get(j).filter(|d| d.is_ascii_digit()) {
                p = p * 10 + (d - b'0') as usize;
                j += 1;
            }
            spec.precision = Some(p);
        }
        i += span + 1;
        arg += 1;
        match conv {
            b'd' | b'i' => {
                let n = vm.check_int(&a, arg)?;
                let mut body = n.unsigned_abs().to_string();
                if let Some(p) = spec.precision {
                    if p == 0 && n == 0 {
                        body.clear();
                    }
                    while body.len() < p {
                        body.insert(0, '0');
                    }
                    spec.zero = false;
                }
                let text = pad(&spec, sign(&spec, n < 0), &body, true);
                out.extend_from_slice(text.as_bytes());
            }
            b'u' | b'o' | b'x' | b'X' => {
                let n = vm.check_int(&a, arg)? as u64;
                let mut body = match conv {
                    b'o' => format!("{n:o}"),
                    b'x' => format!("{n:x}"),
                    b'X' => format!("{n:X}"),
                    _ => n.to_string(),
                };
                if let Some(p) = spec.precision {
                    if p == 0 && n == 0 {
                        body.clear();
                    }
                    while body.len() < p {
                        body.insert(0, '0');
                    }
                    spec.zero = false;
                }
                let head = match (conv, spec.alt, n != 0) {
                    (b'x', true, true) => "0x",
                    (b'X', true, true) => "0X",
                    _ => "",
                };
                if conv == b'o' && spec.alt && !body.starts_with('0') {
                    body.insert(0, '0');
                }
                let text = pad(&spec, head, &body, true);
                out.extend_from_slice(text.as_bytes());
            }
            b'c' => {
                let n = vm.check_int(&a, arg)?;
                let mut text = vec![n as u8];
                if spec.width > 1 {
                    let fill = vec![b' '; spec.width - 1];
                    if spec.left {
                        text.extend_from_slice(&fill);
                    } else {
                        let mut padded = fill;
                        padded.extend_from_slice(&text);
                        text = padded;
                    }
                }
                out.extend_from_slice(&text);
            }
            b'a' | b'A' | b'e' | b'E' | b'f' | b'F' | b'g' | b'G' => {
                let f = vm.check_float(&a, arg)?;
                let upper = conv.is_ascii_uppercase();
                let body = if !f.is_finite() {
                    spec.zero = false;
                    non_finite(f, upper)
                } else {
                    let x = f.abs();
                    match conv.to_ascii_lowercase() {
                        b'a' => format_hex_float(x, spec.precision, upper, spec.alt),
                        b'e' => {
                            let t = format_e(x, spec.precision.unwrap_or(6), spec.alt);
                            if upper { t.to_uppercase() } else { t }
                        }
                        b'f' => format_f(x, spec.precision.unwrap_or(6), spec.alt),
                        _ => {
                            let t = format_g_alt(x, spec.precision.unwrap_or(6), spec.alt);
                            if upper { t.to_uppercase() } else { t }
                        }
                    }
                };
                // Zero padding goes after "0x".
                let negative = f.is_sign_negative();
                let s = sign(&spec, negative);
                let text = if let Some(rest) =
                    body.strip_prefix("0x").or_else(|| body.strip_prefix("0X"))
                {
                    let head = format!("{s}{}", &body[..2]);
                    pad(&spec, &head, rest, true)
                } else {
                    pad(&spec, s, &body, true)
                };
                out.extend_from_slice(text.as_bytes());
            }
            b's' => {
                let v = vm.arg(&a, arg);
                match plain_tostring(vm, v) {
                    Some(s) if form.len() > 2 && s.contains(&0) => {
                        return Err(vm.arg_error(&a, arg, "string contains zeros"));
                    }
                    Some(s) => put_s(&mut out, &s, spec.left, spec.width, spec.precision),
                    None => {
                        // `__tostring`: call it, and go on when it returns.
                        let h = vm.metamethod(v, vm.event(crate::vm::Event::Tostring));
                        let at = a.base + a.n;
                        vm.ensure_stack(at + 3)?;
                        vm.stack[at] = h;
                        vm.stack[at + 1] = v;
                        let state = FormatState {
                            a,
                            i,
                            arg,
                            out,
                            left: spec.left,
                            width: spec.width,
                            precision: spec.precision,
                        };
                        let state = match held.take() {
                            Some(mut held) => {
                                *held = state;
                                held
                            }
                            None => Box::new(state),
                        };
                        return Ok(vm.ask(Request::Call {
                            at,
                            nargs: 1,
                            then: Cont::Lib(super::LibCont::Format(state)),
                        }));
                    }
                }
            }
            b'p' => {
                let v = vm.arg(&a, arg);
                let text = super::base::address(v).unwrap_or_else(|| "(null)".to_string());
                let fill = spec.width.saturating_sub(text.len());
                if spec.left {
                    out.extend_from_slice(text.as_bytes());
                    out.extend(std::iter::repeat_n(b' ', fill));
                } else {
                    out.extend(std::iter::repeat_n(b' ', fill));
                    out.extend_from_slice(text.as_bytes());
                }
            }
            b'q' => match vm.arg(&a, arg) {
                Value::Str(s) => {
                    let bytes = vm.heap.bytes(s).to_vec();
                    quote_string(&bytes, &mut out);
                }
                Value::Int(n) => {
                    let t = if n == i64::MIN {
                        format!("0x{:x}", n as u64)
                    } else {
                        n.to_string()
                    };
                    out.extend_from_slice(t.as_bytes());
                }
                Value::Float(f) => {
                    let t = if f == f64::INFINITY {
                        "1e9999".to_string()
                    } else if f == f64::NEG_INFINITY {
                        "-1e9999".to_string()
                    } else if f.is_nan() {
                        "(0/0)".to_string()
                    } else {
                        let s = if f.is_sign_negative() { "-" } else { "" };
                        format!("{s}{}", format_hex_float(f.abs(), None, false, false))
                    };
                    out.extend_from_slice(t.as_bytes());
                }
                v @ (Value::Nil | Value::Bool(_)) => {
                    out.extend_from_slice(&plain_tostring(vm, v).unwrap_or_default());
                }
                _ => return Err(vm.arg_error(&a, arg, "value has no literal form")),
            },
            _ => {
                return Err(vm.rt_msg(format!("invalid conversion '{spec_text}' to 'format'")));
            }
        }
        vm.check_room(out.capacity())?;
    }
    vm.charge_bytes(out.len())?;
    let v = Value::Str(vm.heap.new_str_vec(out)?);
    vm.ret(&a, &[v])
}

#[cfg(test)]
mod tests {
    use super::format_hex_float;

    #[test]
    fn hex_floats_as_glibc() {
        assert_eq!(format_hex_float(1.0, None, false, false), "0x1p+0");
        assert_eq!(format_hex_float(0.5, None, true, false), "0X1P-1");
        assert_eq!(
            format_hex_float(0.1, None, false, false),
            "0x1.999999999999ap-4"
        );
        assert_eq!(format_hex_float(0.0, None, false, false), "0x0p+0");
        assert_eq!(format_hex_float(1.0, Some(3), false, false), "0x1.000p+0");
        assert_eq!(format_hex_float(1.5, Some(0), false, false), "0x2p+0");
        assert_eq!(
            format_hex_float(2f64.powi(63), None, false, false),
            "0x1p+63"
        );
        assert_eq!(
            format_hex_float(f64::from_bits(1), None, false, false),
            "0x0.0000000000001p-1022"
        );
    }
}
