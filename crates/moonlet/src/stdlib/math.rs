//! The math library (manual §6.7). `random` uses the same generator as C
//! Lua (xoshiro256**), seeded the same way, so seeded scripts draw the same
//! numbers.

use super::{LibCont, new_lib, set_field};
use crate::number::float_to_int;
use crate::value::*;
use crate::vm::{Args, Builtin, Cont, Flow, Request, RtError, Vm};

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    let funcs: [(&'static str, Builtin); 23] = [
        ("random", random),
        ("randomseed", randomseed),
        ("abs", abs),
        ("ceil", ceil),
        ("floor", floor),
        ("fmod", fmod),
        ("modf", modf),
        ("max", max),
        ("min", min),
        ("sqrt", sqrt),
        ("exp", exp),
        ("log", log),
        ("sin", sin),
        ("cos", cos),
        ("tan", tan),
        ("asin", asin),
        ("acos", acos),
        ("atan", atan),
        ("tointeger", tointeger),
        ("type", type_),
        ("ult", ult),
        ("deg", deg),
        ("rad", rad),
    ];
    let lib = new_lib(vm, "math", &funcs)?;
    set_field(vm, lib, "pi", Value::Float(std::f64::consts::PI))?;
    set_field(vm, lib, "huge", Value::Float(f64::INFINITY))?;
    set_field(vm, lib, "maxinteger", Value::Int(i64::MAX))?;
    set_field(vm, lib, "mininteger", Value::Int(i64::MIN))?;
    // A seed nobody can predict, as C Lua's (time and an address).
    let seed = {
        use std::hash::{BuildHasher, Hasher};
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    set_seed(&mut vm.random, seed, 0);
    Ok(())
}

/// xoshiro256**: the next value.
pub(crate) fn next_random(s: &mut [u64; 4]) -> u64 {
    let result = s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
    let t = s[1] << 17;
    s[2] ^= s[0];
    s[3] ^= s[1];
    s[1] ^= s[2];
    s[0] ^= s[3];
    s[2] ^= t;
    s[3] = s[3].rotate_left(45);
    result
}

/// Seeds as C Lua does: the two numbers, two constants, and sixteen values
/// thrown away to spread the seed.
fn set_seed(s: &mut [u64; 4], n1: u64, n2: u64) {
    *s = [n1, 0xff, n2, 0];
    for _ in 0..16 {
        next_random(s);
    }
}

/// A random value in `[0, n]`, without bias.
fn project(mut ran: u64, n: u64, s: &mut [u64; 4]) -> u64 {
    if n & n.wrapping_add(1) == 0 {
        return ran & n;
    }
    // The smallest 2^b - 1 not below n.
    let mut lim = n;
    lim |= lim >> 1;
    lim |= lim >> 2;
    lim |= lim >> 4;
    lim |= lim >> 8;
    lim |= lim >> 16;
    lim |= lim >> 32;
    loop {
        ran &= lim;
        if ran <= n {
            return ran;
        }
        ran = next_random(s);
    }
}

fn random(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let rv = next_random(&mut vm.random);
    let (low, up) = match a.n {
        0 => {
            // A float in [0, 1): the top 53 bits.
            let f = (rv >> 11) as f64 * (0.5f64).powi(53);
            return vm.ret(&a, &[Value::Float(f)]);
        }
        1 => {
            let up = vm.check_int(&a, 0)?;
            if up == 0 {
                // A whole random integer.
                return vm.ret(&a, &[Value::Int(rv as i64)]);
            }
            (1, up)
        }
        2 => (vm.check_int(&a, 0)?, vm.check_int(&a, 1)?),
        _ => return Err(vm.rt_msg("wrong number of arguments")),
    };
    if low > up {
        return Err(vm.arg_error(&a, 0, "interval is empty"));
    }
    let p = project(rv, (up as u64).wrapping_sub(low as u64), &mut vm.random);
    vm.ret(&a, &[Value::Int(p.wrapping_add(low as u64) as i64)])
}

fn randomseed(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let (n1, n2) = if a.n == 0 {
        use std::hash::{BuildHasher, Hasher};
        let n = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        (n, 0)
    } else {
        // Integers, as Lua 5.4.7 takes them ('1.5' is an error).
        let n1 = vm.check_int(&a, 0)? as u64;
        (n1, vm.opt_int(&a, 1, 0)? as u64)
    };
    set_seed(&mut vm.random, n1, n2);
    vm.ret(&a, &[Value::Int(n1 as i64), Value::Int(n2 as i64)])
}

/// A number argument as C Lua's math functions see it: an integer only if
/// it is one (`lua_isinteger`); a string becomes a float.
fn num_arg(vm: &mut Vm, a: &Args, i: usize) -> Result<Value, RtError> {
    match vm.arg(a, i) {
        v @ (Value::Int(_) | Value::Float(_)) => Ok(v),
        _ => Ok(Value::Float(vm.check_float(a, i)?)),
    }
}

fn abs(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = match num_arg(vm, &a, 0)? {
        Value::Int(i) => Value::Int(i.wrapping_abs()),
        Value::Float(f) => Value::Float(f.abs()),
        v => v,
    };
    vm.ret(&a, &[v])
}

/// A float rounded by `round` as an integer if it fits, else as a float.
fn rounded(f: f64) -> Value {
    match float_to_int(f) {
        Some(i) => Value::Int(i),
        None => Value::Float(f),
    }
}

fn floor(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = match num_arg(vm, &a, 0)? {
        Value::Float(f) => rounded(f.floor()),
        v => v,
    };
    vm.ret(&a, &[v])
}

fn ceil(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = match num_arg(vm, &a, 0)? {
        Value::Float(f) => rounded(f.ceil()),
        v => v,
    };
    vm.ret(&a, &[v])
}

fn fmod(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let (x, y) = (num_arg(vm, &a, 0)?, num_arg(vm, &a, 1)?);
    let v = match (x, y) {
        (Value::Int(p), Value::Int(q)) => {
            if q == 0 {
                return Err(vm.arg_error(&a, 1, "zero"));
            }
            // C's fmod: the sign of the dividend.
            Value::Int(if q == -1 { 0 } else { p % q })
        }
        _ => {
            let f = |v: Value| match v {
                Value::Int(i) => i as f64,
                Value::Float(f) => f,
                _ => 0.0,
            };
            Value::Float(f(x) % f(y))
        }
    };
    vm.ret(&a, &[v])
}

fn modf(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // An integer is its own integer part.
    if let Value::Int(i) = vm.arg(&a, 0) {
        return vm.ret(&a, &[Value::Int(i), Value::Float(0.0)]);
    }
    let x = vm.check_float(&a, 0)?;
    // Rounds toward zero; the test keeps inf's fraction at 0.
    let int = if x < 0.0 { x.ceil() } else { x.floor() };
    let frac = if x == int { 0.0 } else { x - int };
    // The integer part is an integer when it fits, as C Lua's.
    vm.ret(&a, &[rounded(int), Value::Float(frac)])
}

/// `x < y` for two numbers; `None` for any other pair.
fn num_lt(x: Value, y: Value) -> Option<bool> {
    use crate::number::*;
    match (x, y) {
        (Value::Int(p), Value::Int(q)) => Some(p < q),
        (Value::Float(p), Value::Float(q)) => Some(p < q),
        (Value::Int(p), Value::Float(q)) => Some(lt_int_float(p, q)),
        (Value::Float(p), Value::Int(q)) => Some(lt_float_int(p, q)),
        _ => None,
    }
}

fn max(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    best_of(vm, a, true)
}

fn min(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    best_of(vm, a, false)
}

/// How far `math.max` (`min`) is: argument `next` is compared with the
/// best so far, of `n` (indices from the first argument).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Best {
    next: u32,
    best: u32,
    n: u32,
    max: bool,
}

/// The argument `<` chooses, as C Lua's: the first, until `best < v`
/// (`v < best` for `min`) says another. Two numbers compare here; any
/// other pair as `<` does, through an `__lt`.
fn best_of(vm: &mut Vm, a: Args, max: bool) -> Result<Flow, RtError> {
    if a.n == 0 {
        return Err(vm.arg_error(&a, 0, "value expected"));
    }
    let b = Best {
        next: 1,
        best: 0,
        n: a.n as u32,
        max,
    };
    best_from(vm, a.base, b)
}

/// Goes on once an `__lt` has answered, at `at` (`n` results).
pub(crate) fn best_resume(
    vm: &mut Vm,
    base: usize,
    at: usize,
    n: usize,
    mut b: Best,
) -> Result<Flow, RtError> {
    if n > 0 && vm.stack[at].truthy() {
        b.best = b.next;
    }
    b.next += 1;
    best_from(vm, base, b)
}

/// Compares from argument `next` on: numbers in a run here, any other
/// pair through `lt_or_handler`, asking for its `__lt` when it has one.
fn best_from(vm: &mut Vm, base: usize, b: Best) -> Result<Flow, RtError> {
    let (n, max) = (b.n as usize, b.max);
    let (mut next, mut best) = (b.next as usize, b.best as usize);
    loop {
        let args = &vm.stack[base..base + n];
        let mut m = args[best];
        let mut pair = None;
        while let Some(&v) = args.get(next) {
            let (x, y) = if max { (m, v) } else { (v, m) };
            match num_lt(x, y) {
                Some(true) => (best, m) = (next, v),
                Some(false) => {}
                None => {
                    pair = Some((x, y));
                    break;
                }
            }
            next += 1;
        }
        let Some((x, y)) = pair else {
            vm.stack[base] = m;
            return Ok(Flow::Return(1));
        };
        match vm.lt_or_handler(x, y, false, false)? {
            Ok(true) => best = next,
            Ok(false) => {}
            Err(h) => {
                let at = base + n;
                vm.ensure_stack(at + 3)?;
                vm.stack[at] = h;
                vm.stack[at + 1] = x;
                vm.stack[at + 2] = y;
                let b = Best {
                    next: next as u32,
                    best: best as u32,
                    ..b
                };
                return Ok(vm.ask(Request::Call {
                    at,
                    nargs: 2,
                    then: Cont::Lib(Box::new(LibCont::Best(b))),
                }));
            }
        }
        next += 1;
    }
}

macro_rules! float_fn {
    ($name:ident, $f:expr) => {
        fn $name(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
            let x = vm.check_float(&a, 0)?;
            let f: fn(f64) -> f64 = $f;
            vm.ret(&a, &[Value::Float(f(x))])
        }
    };
}

float_fn!(sqrt, f64::sqrt);
float_fn!(exp, f64::exp);
float_fn!(sin, f64::sin);
float_fn!(cos, f64::cos);
float_fn!(tan, f64::tan);
float_fn!(asin, f64::asin);
float_fn!(acos, f64::acos);
float_fn!(deg, |x| x * (180.0 / std::f64::consts::PI));
float_fn!(rad, |x| x * (std::f64::consts::PI / 180.0));

fn log(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let x = vm.check_float(&a, 0)?;
    let r = if vm.arg(&a, 1).is_nil() {
        x.ln()
    } else {
        let b = vm.check_float(&a, 1)?;
        if b == 2.0 {
            x.log2()
        } else if b == 10.0 {
            x.log10()
        } else {
            x.ln() / b.ln()
        }
    };
    vm.ret(&a, &[Value::Float(r)])
}

fn atan(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let y = vm.check_float(&a, 0)?;
    let x = if vm.arg(&a, 1).is_nil() {
        1.0
    } else {
        vm.check_float(&a, 1)?
    };
    vm.ret(&a, &[Value::Float(y.atan2(x))])
}

fn tointeger(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let v = match vm.arg(&a, 0) {
        Value::Int(i) => Value::Int(i),
        Value::Float(f) => float_to_int(f).map_or(Value::Nil, Value::Int),
        Value::Str(_) => match vm.to_number(vm.arg(&a, 0)) {
            Some(Value::Int(i)) => Value::Int(i),
            Some(Value::Float(f)) => float_to_int(f).map_or(Value::Nil, Value::Int),
            _ => Value::Nil,
        },
        _ => {
            vm.check_any(&a, 0)?;
            Value::Nil
        }
    };
    vm.ret(&a, &[v])
}

fn type_(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let name: &[u8] = match vm.check_any(&a, 0)? {
        Value::Int(_) => b"integer",
        Value::Float(_) => b"float",
        _ => return vm.ret(&a, &[Value::Nil]),
    };
    let s = vm.new_string(name)?;
    vm.ret(&a, &[s])
}

fn ult(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let (x, y) = (vm.check_int(&a, 0)?, vm.check_int(&a, 1)?);
    vm.ret(&a, &[Value::Bool((x as u64) < (y as u64))])
}
