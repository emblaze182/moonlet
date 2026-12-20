//! `string.pack`, `string.unpack`, `string.packsize` (manual §6.4.2).

use super::Bytes;
use crate::value::*;
use crate::vm::{Args, Flow, RtError, Vm};

/// The native alignment `!` sets without a size, and the size of C's
/// `size_t`, `long` and `lua_Integer` here.
const NATIVE_ALIGN: usize = 8;
const MAX_INT_SIZE: usize = 16;
const SZINT: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Int,
    Uint,
    Float,
    Double,
    Char,
    String,
    Zstr,
    Padding,
    PadAlign,
    Nop,
}

struct Header {
    little: bool,
    max_align: usize,
}

struct Reader<'a> {
    fmt: &'a [u8],
    i: usize,
    /// The call, for errors about the format (its argument 1).
    args: Args,
}

impl Reader<'_> {
    fn digit(&self) -> bool {
        self.fmt.get(self.i).is_some_and(|c| c.is_ascii_digit())
    }

    fn number(&mut self, default: usize) -> usize {
        if !self.digit() {
            return default;
        }
        // As C Lua: digits are read while the size stays below INT_MAX; any
        // left over are read as options.
        let mut n: usize = 0;
        while self.digit() && n <= (i32::MAX as usize - 9) / 10 {
            n = n * 10 + (self.fmt[self.i] - b'0') as usize;
            self.i += 1;
        }
        n
    }

    fn limit(&mut self, vm: &Vm, default: usize) -> Result<usize, RtError> {
        let n = self.number(default);
        if n == 0 || n > MAX_INT_SIZE {
            return Err(vm.rt_msg(format!(
                "integral size ({n}) out of limits [1,{MAX_INT_SIZE}]"
            )));
        }
        Ok(n)
    }

    /// The next option: its kind and size; `None` at the end.
    fn option(&mut self, vm: &Vm, h: &mut Header) -> Result<Option<(Kind, usize)>, RtError> {
        let Some(&c) = self.fmt.get(self.i) else {
            return Ok(None);
        };
        self.i += 1;
        Ok(Some(match c {
            b'b' => (Kind::Int, 1),
            b'B' => (Kind::Uint, 1),
            b'h' => (Kind::Int, 2),
            b'H' => (Kind::Uint, 2),
            b'l' | b'j' => (Kind::Int, 8),
            b'L' | b'J' | b'T' => (Kind::Uint, 8),
            b'f' => (Kind::Float, 4),
            b'n' | b'd' => (Kind::Double, 8),
            b'i' => (Kind::Int, self.limit(vm, 4)?),
            b'I' => (Kind::Uint, self.limit(vm, 4)?),
            b's' => (Kind::String, self.limit(vm, 8)?),
            b'c' => {
                if !self.digit() {
                    return Err(vm.rt_msg("missing size for format option 'c'"));
                }
                (Kind::Char, self.number(0))
            }
            b'z' => (Kind::Zstr, 0),
            b'x' => (Kind::Padding, 1),
            b'X' => (Kind::PadAlign, 0),
            b' ' => (Kind::Nop, 0),
            b'<' => {
                h.little = true;
                (Kind::Nop, 0)
            }
            b'>' => {
                h.little = false;
                (Kind::Nop, 0)
            }
            b'=' => {
                h.little = cfg!(target_endian = "little");
                (Kind::Nop, 0)
            }
            b'!' => {
                h.max_align = self.limit(vm, NATIVE_ALIGN)?;
                (Kind::Nop, 0)
            }
            other => {
                // The byte as it is, as C Lua's `%c` writes it.
                let shown = crate::text::lossless(&[other]);
                return Err(vm.rt_msg(format!("invalid format option '{shown}'")));
            }
        }))
    }

    /// The next option with the padding to align it after `total` bytes.
    fn details(
        &mut self,
        vm: &Vm,
        h: &mut Header,
        total: usize,
    ) -> Result<Option<(Kind, usize, usize)>, RtError> {
        let Some((kind, size)) = self.option(vm, h)? else {
            return Ok(None);
        };
        let mut align = size;
        if kind == Kind::PadAlign {
            // Aligned as the option after it, which must have a size.
            // The next option only sets the alignment: it is used up.
            match self.option(vm, h)? {
                Some((k, s)) if k != Kind::Char && s != 0 => align = s,
                _ => return Err(vm.arg_error(&self.args, 0, "invalid next option for option 'X'")),
            }
        }
        let mut pad = 0;
        if align > 1 && kind != Kind::Char {
            let align = align.min(h.max_align);
            if align & (align - 1) != 0 {
                return Err(vm.arg_error(
                    &self.args,
                    0,
                    "format asks for alignment not power of 2",
                ));
            }
            pad = (align - (total & (align - 1))) & (align - 1);
        }
        Ok(Some((kind, size, pad)))
    }
}

fn pack_int(out: &mut Vec<u8>, v: u64, little: bool, size: usize, negative: bool) {
    let mut bytes = vec![if negative { 0xff } else { 0 }; size];
    for (i, b) in bytes.iter_mut().enumerate().take(size.min(8)) {
        *b = (v >> (8 * i)) as u8;
    }
    if !little {
        bytes.reverse();
    }
    out.extend_from_slice(&bytes);
}

/// A format as C Lua reads it, a C string: up to its first zero byte.
fn c_string(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}

pub(super) fn pack(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let fmt = vm.check_str(&a, 0)?;
    vm.charge_scan(fmt.len())?;
    // C Lua then pushes a nil after the arguments (a mark for its
    // buffer), so a missing value is reported as "got nil".
    vm.ensure_stack(a.base + a.n + 1)?;
    vm.stack[a.base + a.n] = Value::Nil;
    let a = Args { n: a.n + 1, ..a };
    let fmt = c_string(&fmt);
    let mut r = Reader { fmt, i: 0, args: a };
    let mut h = Header {
        little: cfg!(target_endian = "little"),
        max_align: 1,
    };
    let mut out = Bytes::default();
    let mut arg = 0;
    while let Some((kind, size, pad)) = r.details(vm, &mut h, out.len())? {
        out.reserve(vm, pad + size)?;
        let data = &mut out.data;
        data.extend(std::iter::repeat_n(0u8, pad));
        match kind {
            Kind::Int | Kind::Uint => {
                arg += 1;
                let n = vm.check_int(&a, arg)?;
                if size < SZINT {
                    let bits = size * 8;
                    if kind == Kind::Int {
                        let lim = 1i64 << (bits - 1);
                        if !(-lim <= n && n < lim) {
                            return Err(vm.arg_error(&a, arg, "integer overflow"));
                        }
                    } else if (n as u64) >= (1u64 << bits) {
                        return Err(vm.arg_error(&a, arg, "unsigned overflow"));
                    }
                }
                pack_int(data, n as u64, h.little, size, kind == Kind::Int && n < 0);
            }
            Kind::Float | Kind::Double => {
                arg += 1;
                let f = vm.check_float(&a, arg)?;
                let mut bytes = if kind == Kind::Float {
                    (f as f32).to_le_bytes().to_vec()
                } else {
                    f.to_le_bytes().to_vec()
                };
                if !h.little {
                    bytes.reverse();
                }
                data.extend_from_slice(&bytes);
            }
            Kind::Char => {
                arg += 1;
                let s = vm.check_str(&a, arg)?;
                if s.len() > size {
                    return Err(vm.arg_error(&a, arg, "string longer than given size"));
                }
                data.extend_from_slice(&s);
                data.extend(std::iter::repeat_n(0u8, size - s.len()));
            }
            Kind::String => {
                arg += 1;
                let s = vm.check_str(&a, arg)?;
                if size < 8 && (s.len() as u64) >= (1u64 << (size * 8)) {
                    return Err(vm.arg_error(&a, arg, "string length does not fit in given size"));
                }
                pack_int(data, s.len() as u64, h.little, size, false);
                out.append(vm, &s)?;
            }
            Kind::Zstr => {
                arg += 1;
                let s = vm.check_str(&a, arg)?;
                if s.contains(&0) {
                    return Err(vm.arg_error(&a, arg, "string contains zeros"));
                }
                out.append(vm, &s)?;
                out.push(vm, 0)?;
            }
            Kind::Padding => data.push(0),
            Kind::PadAlign | Kind::Nop => {}
        }
    }
    vm.charge_bytes(out.len())?;
    let v = vm.new_string(&out)?;
    vm.ret(&a, &[v])
}

pub(super) fn packsize(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let fmt = vm.check_str(&a, 0)?;
    vm.charge_scan(fmt.len())?;
    let fmt = c_string(&fmt);
    let mut r = Reader { fmt, i: 0, args: a };
    let mut h = Header {
        little: true,
        max_align: 1,
    };
    let mut total: usize = 0;
    while let Some((kind, size, pad)) = r.details(vm, &mut h, total)? {
        if matches!(kind, Kind::String | Kind::Zstr) {
            return Err(vm.arg_error(&a, 0, "variable-length format"));
        }
        let size = if matches!(kind, Kind::PadAlign | Kind::Nop) {
            0
        } else {
            size
        };
        total = match total.checked_add(pad).and_then(|t| t.checked_add(size)) {
            Some(t) if t <= i32::MAX as usize => t,
            _ => return Err(vm.arg_error(&a, 0, "format result too large")),
        };
    }
    vm.ret(&a, &[Value::Int(total as i64)])
}

fn unpack_int(
    vm: &Vm,
    data: &[u8],
    little: bool,
    size: usize,
    signed: bool,
) -> Result<i64, RtError> {
    let mut bytes = data.to_vec();
    if !little {
        bytes.reverse();
    }
    let limit = size.min(SZINT);
    let mut res: u64 = 0;
    for i in (0..limit).rev() {
        res = (res << 8) | u64::from(bytes[i]);
    }
    if size < SZINT {
        if signed {
            let mask = 1u64 << (size * 8 - 1);
            res = (res ^ mask).wrapping_sub(mask);
        }
    } else if size > SZINT {
        // The bytes beyond 8 must only extend the sign.
        let fill = if signed && (res as i64) < 0 { 0xff } else { 0 };
        if bytes[SZINT..size].iter().any(|&b| b != fill) {
            return Err(vm.rt_msg(format!("{size}-byte integer does not fit into Lua Integer")));
        }
    }
    Ok(res as i64)
}

pub(super) fn unpack(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let fmt = vm.check_str(&a, 0)?;
    vm.charge_scan(fmt.len())?;
    let fmt = c_string(&fmt);
    let data = vm.check_str(&a, 1)?;
    let ld = data.len() as i64;
    let given = vm.opt_int(&a, 2, 1)?;
    // As string positions: 0 and those before the start mean 1.
    let start = if given > 0 {
        given
    } else if given == 0 || given.unsigned_abs() > ld as u64 {
        1
    } else {
        ld + given + 1
    };
    if start - 1 > ld {
        return Err(vm.arg_error(&a, 2, "initial position out of string"));
    }
    let mut pos = (start - 1) as usize;
    let mut r = Reader { fmt, i: 0, args: a };
    let mut h = Header {
        little: cfg!(target_endian = "little"),
        max_align: 1,
    };
    let start = a.base + a.n;
    let mut end = start;
    while let Some((kind, size, pad)) = r.details(vm, &mut h, pos)? {
        if pad > data.len() - pos || size > data.len() - pos - pad {
            return Err(vm.arg_error(&a, 1, "data string too short"));
        }
        pos += pad;
        vm.ensure_stack(end + 2)?;
        match kind {
            Kind::Int | Kind::Uint => {
                let n = unpack_int(
                    vm,
                    &data[pos..pos + size],
                    h.little,
                    size,
                    kind == Kind::Int,
                )?;
                vm.stack[end] = Value::Int(n);
                end += 1;
            }
            Kind::Float | Kind::Double => {
                let mut bytes = data[pos..pos + size].to_vec();
                if !h.little {
                    bytes.reverse();
                }
                let f = if kind == Kind::Float {
                    f64::from(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                } else {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&bytes);
                    f64::from_le_bytes(b)
                };
                vm.stack[end] = Value::Float(f);
                end += 1;
            }
            Kind::Char => {
                vm.stack[end] = vm.new_string(&data[pos..pos + size])?;
                end += 1;
            }
            Kind::String => {
                let len = unpack_int(vm, &data[pos..pos + size], h.little, size, false)? as u64;
                if len > (data.len() - pos - size) as u64 {
                    return Err(vm.arg_error(&a, 1, "data string too short"));
                }
                let from = pos + size;
                vm.stack[end] = vm.new_string(&data[from..from + len as usize])?;
                end += 1;
                pos += len as usize;
            }
            Kind::Zstr => {
                let Some(len) = data[pos..].iter().position(|&b| b == 0) else {
                    return Err(vm.arg_error(&a, 1, "unfinished string for format 'z'"));
                };
                vm.stack[end] = vm.new_string(&data[pos..pos + len])?;
                end += 1;
                pos += len + 1;
            }
            Kind::Padding | Kind::PadAlign | Kind::Nop => {}
        }
        pos += size;
        if end - start > 1_000_000 {
            return Err(vm.rt_msg("too many results"));
        }
    }
    vm.ensure_stack(end + 1)?;
    vm.stack[end] = Value::Int(pos as i64 + 1);
    end += 1;
    vm.stack.copy_within(start..end, a.base);
    Ok(Flow::Return(end - start))
}
