//! Numbers as the engine writes them, for host libraries that write
//! numbers as Lua does.
//!
//! (Inside the engine, this is also where numbers are read from strings and
//! where the arithmetic of integers and floats is, as §3.4.1 to §3.4.4 of
//! the manual give them.)

use crate::lexer::is_space;
use std::fmt::Write;

/// A number read from text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Number {
    Int(i64),
    Float(f64),
}

fn trim(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|&c| !is_space(c))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&c| !is_space(c))
        .map_or(start, |e| e + 1);
    &bytes[start..end]
}

/// Converts a string to a number as Lua does for numerals and for strings
/// used as numbers: spaces around it, an optional sign, decimal or
/// hexadecimal, integer when it fits, otherwise float.
pub(crate) fn str_to_number(text: &[u8]) -> Option<Number> {
    let text = trim(text);
    if let Some(i) = str_to_int(text) {
        return Some(Number::Int(i));
    }
    str_to_float(text).map(Number::Float)
}

fn split_sign(text: &[u8]) -> (bool, &[u8]) {
    match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    }
}

fn hex_prefix(text: &[u8]) -> Option<&[u8]> {
    if text.len() >= 2 && text[0] == b'0' && (text[1] == b'x' || text[1] == b'X') {
        Some(&text[2..])
    } else {
        None
    }
}

fn str_to_int(text: &[u8]) -> Option<i64> {
    let (negative, body) = split_sign(text);
    let mut value: u64 = 0;
    if let Some(digits) = hex_prefix(body) {
        if digits.is_empty() {
            return None;
        }
        for &c in digits {
            // Hexadecimal integers wrap around.
            value = value
                .wrapping_mul(16)
                .wrapping_add((c as char).to_digit(16)? as u64);
        }
    } else {
        if body.is_empty() {
            return None;
        }
        for &c in body {
            if !c.is_ascii_digit() {
                return None;
            }
            value = value.checked_mul(10)?.checked_add(u64::from(c - b'0'))?;
        }
        // A decimal integer that does not fit is read as a float.
        let limit = if negative {
            1u64 << 63
        } else {
            (1u64 << 63) - 1
        };
        if value > limit {
            return None;
        }
    }
    let value = value as i64;
    Some(if negative {
        value.wrapping_neg()
    } else {
        value
    })
}

fn str_to_float(text: &[u8]) -> Option<f64> {
    // `inf` and `nan` are not numerals.
    if text.iter().any(|&c| c == b'n' || c == b'N') {
        return None;
    }
    let (negative, body) = split_sign(text);
    let value = match hex_prefix(body) {
        Some(hex) => hex_float(hex)?,
        None => decimal_float(body)?,
    };
    Some(if negative { -value } else { value })
}

fn decimal_float(body: &[u8]) -> Option<f64> {
    let mut i = 0;
    let mut digits = 0;
    while i < body.len() && body[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < body.len() && body[i] == b'.' {
        i += 1;
        while i < body.len() && body[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < body.len() && (body[i] == b'e' || body[i] == b'E') {
        i += 1;
        if i < body.len() && (body[i] == b'+' || body[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < body.len() && body[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
    }
    if i != body.len() {
        return None;
    }
    std::str::from_utf8(body).ok()?.parse::<f64>().ok()
}

/// A hexadecimal float after its `0x`: digits, an optional fraction and an
/// optional binary exponent, rounded correctly to nearest, ties to even.
fn hex_float(body: &[u8]) -> Option<f64> {
    let mut mantissa: u64 = 0;
    let mut exponent: i64 = 0;
    let mut sticky = false;
    let mut any_digit = false;
    let mut i = 0;
    let mut seen_dot = false;
    while i < body.len() {
        let c = body[i];
        if c == b'.' {
            if seen_dot {
                return None;
            }
            seen_dot = true;
        } else if let Some(d) = (c as char).to_digit(16) {
            any_digit = true;
            if mantissa >> 60 == 0 {
                mantissa = mantissa * 16 + u64::from(d);
                if seen_dot {
                    exponent -= 4;
                }
            } else {
                // Digits beyond what 64 bits hold only decide rounding.
                sticky |= d != 0;
                if !seen_dot {
                    exponent += 4;
                }
            }
        } else {
            break;
        }
        i += 1;
    }
    if !any_digit {
        return None;
    }
    if i < body.len() && (body[i] == b'p' || body[i] == b'P') {
        i += 1;
        let (negative, rest) = split_sign(&body[i..]);
        if rest.is_empty() {
            return None;
        }
        let mut e: i64 = 0;
        for &c in rest {
            if !c.is_ascii_digit() {
                return None;
            }
            e = (e * 10 + i64::from(c - b'0')).min(1 << 20);
        }
        exponent += if negative { -e } else { e };
        i = body.len();
    }
    if i != body.len() {
        return None;
    }
    Some(make_float(mantissa, exponent, sticky))
}

/// `mantissa * 2^exponent`, with `sticky` saying whether nonzero bits were
/// dropped below the mantissa, rounded to the nearest double.
fn make_float(mantissa: u64, exponent: i64, sticky: bool) -> f64 {
    if mantissa == 0 {
        return 0.0;
    }
    // Normalise so the top bit is bit 63: value = m * 2^(e).
    let shift = mantissa.leading_zeros();
    let m = mantissa << shift;
    let e = exponent - i64::from(shift);
    // The value is m * 2^e with 2^63 <= m < 2^64; its binary exponent:
    let top = e + 63;
    if top > 1023 {
        return f64::INFINITY;
    }
    // How many bits of m the result keeps: 53 for normal numbers, fewer
    // below 2^-1022.
    let keep: i64 = if top >= -1022 { 53 } else { 53 - (-1022 - top) };
    if keep < 0 {
        return 0.0;
    }
    let drop = 64 - keep;
    let (kept, half, rest) = if drop >= 64 {
        (0u64, m >> 63 == 1 && keep == 0, (m << 1) != 0 || sticky)
    } else {
        let kept = m >> drop;
        let half = (m >> (drop - 1)) & 1 == 1;
        let mask = if drop >= 2 {
            (1u64 << (drop - 1)) - 1
        } else {
            0
        };
        (kept, half, (m & mask) != 0 || sticky)
    };
    let round_up = half && (rest || kept & 1 == 1);
    let kept = kept + u64::from(round_up);
    // kept * 2^(e + drop)
    let scale = e + drop;
    scale_by_power_of_two(kept as f64, scale)
}

/// `2^k` for `-1022 <= k <= 1023`.
fn pow2(k: i64) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

/// `x * 2^n`, exact when the result is representable (the caller has
/// already rounded `x` to the bits the result can hold).
fn scale_by_power_of_two(mut x: f64, mut n: i64) -> f64 {
    while n > 1023 {
        x *= pow2(1023);
        n -= 1023;
    }
    while n < -1022 {
        x *= pow2(-1022);
        n += 1022;
    }
    x * pow2(n)
}

/// A float written as `%.14g` writes it, with `.0` added when it would read
/// back as an integer: how `tostring` writes floats.
pub(crate) fn float_to_string(f: f64) -> String {
    let mut text = format_g(f, 14);
    if text.bytes().all(|c| c.is_ascii_digit() || c == b'-') {
        text.push_str(".0");
    }
    text
}

/// C's `%.<precision>g`, as `string.format` writes it: every digit
/// exact, rounded as C rounds them; `inf`, `-inf`, `nan` and `-nan` for
/// what is not finite. `tostring` writes floats with `format_g(x, 14)`
/// (and adds `.0` to those that would read back as integers).
///
/// ```
/// use moonlet::number::format_g;
/// assert_eq!(format_g(0.1, 14), "0.1");
/// assert_eq!(format_g(1.0 / 3.0, 14), "0.33333333333333");
/// assert_eq!(format_g(1e15, 14), "1e+15");
/// assert_eq!(format_g(0.1, 17), "0.10000000000000001");
/// ```
pub fn format_g(x: f64, precision: usize) -> String {
    // A double has at most 767 significant digits; asked for more, C
    // writes the same as for 800, since it drops the trailing zeros.
    format_g_alt(x, precision.min(800), false)
}

/// C's `%.<precision>g`, with `alt` for the `#` flag.
pub(crate) fn format_g_alt(f: f64, precision: usize, alt: bool) -> String {
    if !f.is_finite() {
        return non_finite(f);
    }
    let p = precision.max(1);
    // Style e with precision P - 1 gives the P significant digits and the
    // exponent X. When P > X >= -4, C writes style f with precision
    // P - (X + 1) instead, which rounds at the same digit: the same digits
    // with the point moved. So one conversion serves both styles.
    let (mut text, exp) = scientific(f, p - 1);
    if !alt {
        strip_fraction_zeros(&mut text);
    }
    if exp < -4 || exp >= p as i64 {
        if alt && !text.contains('.') {
            text.push('.');
        }
        push_exponent(&mut text, exp);
        return text;
    }
    let sign = usize::from(f.is_sign_negative());
    if let Some(dot) = text.find('.') {
        text.remove(dot);
    }
    if exp < 0 {
        // The point, then -X - 1 zeros before the digits.
        text.insert_str(sign, &"0.000"[..(1 - exp) as usize]);
        return text;
    }
    let point = sign + exp as usize + 1;
    while text.len() < point {
        text.push('0');
    }
    if text.len() > point || alt {
        text.insert(point, '.');
    }
    text
}

/// C's `%.<precision>e`.
pub(crate) fn format_e(f: f64, precision: usize, alt: bool) -> String {
    if !f.is_finite() {
        return non_finite(f);
    }
    let (mut text, exp) = scientific(f, precision);
    if alt && precision == 0 {
        text.push('.');
    }
    push_exponent(&mut text, exp);
    text
}

/// `f` as `d.ddd` with `precision` digits after the point, every digit
/// exact, and its exponent apart.
fn scientific(f: f64, precision: usize) -> (String, i64) {
    let mut text = String::with_capacity(precision + 8);
    // Writing to a String does not fail.
    let _ = write!(text, "{f:.precision$e}");
    let e = text.rfind('e').unwrap_or(text.len());
    let exp = text[e + 1..].parse().unwrap_or(0);
    text.truncate(e);
    (text, exp)
}

/// The exponent as C writes it: a sign and at least two digits.
fn push_exponent(text: &mut String, exp: i64) {
    text.push('e');
    text.push(if exp < 0 { '-' } else { '+' });
    let a = exp.unsigned_abs();
    if a >= 100 {
        text.push(char::from(b'0' + (a / 100 % 10) as u8));
    }
    text.push(char::from(b'0' + (a / 10 % 10) as u8));
    text.push(char::from(b'0' + (a % 10) as u8));
}

/// C's `%.<precision>f`.
pub(crate) fn format_f(f: f64, precision: usize, alt: bool) -> String {
    if !f.is_finite() {
        return non_finite(f);
    }
    let mut text = format!("{:.*}", precision, f);
    if alt && precision == 0 {
        text.push('.');
    }
    text
}

fn non_finite(f: f64) -> String {
    if f.is_nan() {
        if f.is_sign_negative() { "-nan" } else { "nan" }.into()
    } else if f > 0.0 {
        "inf".into()
    } else {
        "-inf".into()
    }
}

fn strip_fraction_zeros(text: &mut String) {
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
}

/// The integer a float has, if it is integral and in range.
pub(crate) fn float_to_int(f: f64) -> Option<i64> {
    // -2^63 <= f < 2^63, and no fraction.
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f) && f.floor() == f {
        Some(f as i64)
    } else {
        None
    }
}

/// Integer floor division; the caller has checked `b != 0`.
pub(crate) fn int_floor_div(a: i64, b: i64) -> i64 {
    if b == -1 {
        return a.wrapping_neg();
    }
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

/// Integer modulo with the sign of the divisor; the caller has checked `b != 0`.
pub(crate) fn int_mod(a: i64, b: i64) -> i64 {
    if b == -1 {
        return 0;
    }
    let r = a % b;
    if r != 0 && ((r < 0) != (b < 0)) {
        r + b
    } else {
        r
    }
}

/// Float modulo with the sign of the divisor.
pub(crate) fn float_mod(a: f64, b: f64) -> f64 {
    let r = a % b;
    if r != 0.0 && ((r < 0.0) != (b < 0.0)) {
        r + b
    } else {
        r
    }
}

pub(crate) fn float_floor_div(a: f64, b: f64) -> f64 {
    (a / b).floor()
}

/// Logical shift left; a negative count shifts right; 64 or more gives 0.
pub(crate) fn shift_left(a: i64, n: i64) -> i64 {
    if n <= -64 || n >= 64 {
        0
    } else if n >= 0 {
        ((a as u64) << n) as i64
    } else {
        ((a as u64) >> (-n)) as i64
    }
}

/// `i < f`, exact for every integer and float.
pub(crate) fn lt_int_float(i: i64, f: f64) -> bool {
    if f.is_nan() {
        return false;
    }
    if f >= 9_223_372_036_854_775_808.0 {
        return true;
    }
    if f <= -9_223_372_036_854_775_808.0 {
        // i >= -2^63 >= f; only equal is possible, never less.
        return false;
    }
    i < f.ceil() as i64
}

/// `i <= f`.
pub(crate) fn le_int_float(i: i64, f: f64) -> bool {
    if f.is_nan() {
        return false;
    }
    if f >= 9_223_372_036_854_775_808.0 {
        return true;
    }
    if f < -9_223_372_036_854_775_808.0 {
        return false;
    }
    i <= f.floor() as i64
}

/// `f < i`.
pub(crate) fn lt_float_int(f: f64, i: i64) -> bool {
    if f.is_nan() {
        return false;
    }
    if f >= 9_223_372_036_854_775_808.0 {
        return false;
    }
    if f < -9_223_372_036_854_775_808.0 {
        return true;
    }
    (f.floor() as i64) < i
}

/// `f <= i`.
pub(crate) fn le_float_int(f: f64, i: i64) -> bool {
    if f.is_nan() {
        return false;
    }
    if f >= 9_223_372_036_854_775_808.0 {
        return false;
    }
    if f <= -9_223_372_036_854_775_808.0 {
        return true;
    }
    (f.ceil() as i64) <= i
}

/// `i == f`, exactly.
pub(crate) fn eq_int_float(i: i64, f: f64) -> bool {
    float_to_int(f) == Some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(text: &str) -> Option<Number> {
        str_to_number(text.as_bytes())
    }

    #[test]
    fn integers() {
        assert_eq!(num("10"), Some(Number::Int(10)));
        assert_eq!(num("  -7  "), Some(Number::Int(-7)));
        assert_eq!(num("+7"), Some(Number::Int(7)));
        assert_eq!(num("0x10"), Some(Number::Int(16)));
        assert_eq!(num("-0x10"), Some(Number::Int(-16)));
        assert_eq!(num("9223372036854775807"), Some(Number::Int(i64::MAX)));
        assert_eq!(num("-9223372036854775808"), Some(Number::Int(i64::MIN)));
        assert_eq!(
            num("9223372036854775808"),
            Some(Number::Float(9223372036854775808.0))
        );
        assert_eq!(num("0x7fffffffffffffff"), Some(Number::Int(i64::MAX)));
        assert_eq!(num("0xffffffffffffffff"), Some(Number::Int(-1)));
    }

    #[test]
    fn floats() {
        assert_eq!(num("1e1"), Some(Number::Float(10.0)));
        assert_eq!(num(".5"), Some(Number::Float(0.5)));
        assert_eq!(num("5."), Some(Number::Float(5.0)));
        assert_eq!(num(" 0x.8 "), Some(Number::Float(0.5)));
        assert_eq!(num("0x1p4"), Some(Number::Float(16.0)));
        assert_eq!(num("0x1P-2"), Some(Number::Float(0.25)));
        assert_eq!(num("0xA."), Some(Number::Float(10.0)));
        assert_eq!(num("0x1p-1074"), Some(Number::Float(f64::from_bits(1))));
        assert_eq!(num("0x1p-1075"), Some(Number::Float(0.0)));
        assert_eq!(num("0x1.8p-1074"), Some(Number::Float(f64::from_bits(2))));
        assert_eq!(num("0x1p1024"), Some(Number::Float(f64::INFINITY)));
        assert_eq!(num("0x1.fffffffffffff8p0"), Some(Number::Float(2.0)));
        assert_eq!(
            num("0x1.fffffffffffff7ffffffp0"),
            Some(Number::Float(f64::from_bits(0x3FFF_FFFF_FFFF_FFFF)))
        );
        assert_eq!(
            num("0x123456789abcdef0123p0"),
            Some(Number::Float(0x123456789abcdef0123u128 as f64))
        );
    }

    #[test]
    fn not_numbers() {
        for bad in [
            "", " ", "-", "0x", "1e", "1e+", "inf", "nan", "1.2.3", "0x1p", "abc", "1 2", "--1",
            ".", "0x.p1", "1f",
        ] {
            assert_eq!(num(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn float_text() {
        assert_eq!(float_to_string(1.0), "1.0");
        assert_eq!(float_to_string(-0.0), "-0.0");
        assert_eq!(float_to_string(0.1), "0.1");
        assert_eq!(float_to_string(1e15), "1e+15");
        assert_eq!(float_to_string(1e14), "1e+14");
        assert_eq!(float_to_string(123456789012345.0), "1.2345678901234e+14");
        assert_eq!(float_to_string(12345678901234.0), "12345678901234.0");
        assert_eq!(float_to_string(2.0f64.powi(63)), "9.2233720368548e+18");
        assert_eq!(float_to_string(1e-5), "1e-05");
        assert_eq!(float_to_string(0.0001), "0.0001");
        assert_eq!(float_to_string(std::f64::consts::PI), "3.1415926535898");
        assert_eq!(float_to_string(f64::INFINITY), "inf");
        assert_eq!(float_to_string(f64::NEG_INFINITY), "-inf");
        assert_eq!(float_to_string(1e300 * 10.0), "1e+301");
        assert_eq!(format_g(0.5, 1), "0.5");
        assert_eq!(format_g(99999.5, 5), "1e+05");
        assert_eq!(format_g_alt(100.0, 6, true), "100.000");
        assert_eq!(format_e(12345.678, 2, false), "1.23e+04");
        assert_eq!(format_f(2.5, 0, false), "2");
        assert_eq!(format_f(0.125, 2, false), "0.12");
    }

    /// The hard cases of `%g`, each text as C's printf writes it for the
    /// same double: ties (C rounds them to even), the switch between the
    /// two styles before and after rounding, subnormals, every digit of a
    /// large precision, zeros, every precision from 1 to 17, and the `#`
    /// flag.
    #[test]
    fn format_g_as_c_writes_it() {
        let cases = [
            (0.5, 1, "0.5"),
            (1.5, 1, "2"),
            (2.5, 1, "2"),
            (3.5, 1, "4"),
            (8.5, 1, "8"),
            (0.25, 1, "0.2"),
            (0.75, 1, "0.8"),
            (0.125, 2, "0.12"),
            (0.375, 2, "0.38"),
            (123456789012345.0, 14, "1.2345678901234e+14"),
            (2.5e-1, 1, "0.2"),
            (9.5, 1, "1e+01"),
            (99.5, 2, "1e+02"),
            (0.95, 1, "0.9"),
            (0.0001, 14, "0.0001"),
            (0.00001, 14, "1e-05"),
            (9.99995e-5, 5, "9.9999e-05"),
            (9.99995e-5, 6, "9.99995e-05"),
            (99999.5, 5, "1e+05"),
            (99999.4, 5, "99999"),
            (1e14, 15, "100000000000000"),
            (1e15, 15, "1e+15"),
            (1e15, 14, "1e+15"),
            (999999999999999.0, 14, "1e+15"),
            (0.000099999999999999, 14, "9.9999999999999e-05"),
            (5e-324, 14, "4.9406564584125e-324"),
            (5e-324, 1, "5e-324"),
            // The largest subnormal.
            (
                f64::from_bits(0x000f_ffff_ffff_ffff),
                17,
                "2.2250738585072009e-308",
            ),
            (f64::MIN_POSITIVE, 17, "2.2250738585072014e-308"),
            (1e-310, 6, "1e-310"),
            (f64::MAX, 17, "1.7976931348623157e+308"),
            (
                f64::MAX,
                400,
                concat!(
                    "179769313486231570814527423731704356798070567525844996598917",
                    "476803157260780028538760589558632766878171540458953514382464",
                    "234321326889464182768467546703537516986049910576551282076245",
                    "490090389328944075868508455133942304583236903222948165808559",
                    "332123348274797826204144723168738177180919299881250404026184",
                    "124858368",
                ),
            ),
            (0.1, 40, "0.1000000000000000055511151231257827021182"),
            (1e23, 30, "99999999999999991611392"),
            (9223372036854775808.0, 14, "9.2233720368548e+18"),
            (
                5e-324,
                800,
                concat!(
                    "4.9406564584124654417656879286822137236505980261432476442558",
                    "568250067550727020875186529983636163599237979656469544571773",
                    "092665671035593979639877479601078187812630071319031140452784",
                    "581716784898210368871863605699873072305000638740915356498438",
                    "731247339727316961514003171538539807412623856559117102665855",
                    "668676818703956031062493194527159149245532930545654440112748",
                    "012970999954193198940908041656332452475714786901472678015935",
                    "523861155013480352649347201937902681071074917033322268447533",
                    "357208324319360923828934583680601060115061698097530783422773",
                    "183292479049825247307763759272478746560847782037344696995336",
                    "470179726777175851256605511991315048911014510378627381672509",
                    "558373897335989936648099411642057026370902792427675445652290",
                    "87538682506419718265533447265625e-324",
                ),
            ),
            (0.0, 14, "0"),
            (-0.0, 1, "-0"),
            (-0.0, 14, "-0"),
            (-0.0, 17, "-0"),
            (-1.5, 14, "-1.5"),
        ];
        for (x, p, want) in cases {
            assert_eq!(format_g(x, p), want, "{x:e}, precision {p}");
        }
        let alt = [
            (100.0, 6, "100.000"),
            (-0.0, 6, "-0.00000"),
            (0.0001, 1, "0.0001"),
            (123.0, 1, "1.e+02"),
            (1e-5, 3, "1.00e-05"),
            (2.5, 1, "2."),
            (0.5, 3, "0.500"),
            (1e100, 2, "1.0e+100"),
            // Rounding carries 99999.5 from fixed style into e style. Some C
            // libraries then write `1.e+05`, dropping the zeros `#` keeps;
            // C's definition of `%g` gives these.
            (99999.5, 5, "1.0000e+05"),
            (0.0, 1, "0."),
        ];
        for (x, p, want) in alt {
            assert_eq!(format_g_alt(x, p, true), want, "{x:e}, precision {p}, #");
        }
        let every = [
            (
                2.0 / 3.0,
                [
                    "0.7",
                    "0.67",
                    "0.667",
                    "0.6667",
                    "0.66667",
                    "0.666667",
                    "0.6666667",
                    "0.66666667",
                    "0.666666667",
                    "0.6666666667",
                    "0.66666666667",
                    "0.666666666667",
                    "0.6666666666667",
                    "0.66666666666667",
                    "0.666666666666667",
                    "0.6666666666666666",
                    "0.66666666666666663",
                ],
            ),
            (
                5e-324,
                [
                    "5e-324",
                    "4.9e-324",
                    "4.94e-324",
                    "4.941e-324",
                    "4.9407e-324",
                    "4.94066e-324",
                    "4.940656e-324",
                    "4.9406565e-324",
                    "4.94065646e-324",
                    "4.940656458e-324",
                    "4.9406564584e-324",
                    "4.94065645841e-324",
                    "4.940656458412e-324",
                    "4.9406564584125e-324",
                    "4.94065645841247e-324",
                    "4.940656458412465e-324",
                    "4.9406564584124654e-324",
                ],
            ),
            (
                123456.789,
                [
                    "1e+05",
                    "1.2e+05",
                    "1.23e+05",
                    "1.235e+05",
                    "1.2346e+05",
                    "123457",
                    "123456.8",
                    "123456.79",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                    "123456.789",
                ],
            ),
        ];
        for (x, texts) in every {
            for (p, want) in (1..).zip(texts) {
                assert_eq!(format_g(x, p), want, "{x:e}, precision {p}");
            }
        }
        assert_eq!(format_g(f64::INFINITY, 14), "inf");
        assert_eq!(format_g(f64::NEG_INFINITY, 6), "-inf");
        assert_eq!(format_g(f64::NAN, 14), "nan");
        assert_eq!(format_g(-f64::NAN, 1), "-nan");
    }

    #[test]
    fn integer_division_and_modulo() {
        assert_eq!(int_floor_div(7, 2), 3);
        assert_eq!(int_floor_div(-7, 2), -4);
        assert_eq!(int_floor_div(7, -2), -4);
        assert_eq!(int_floor_div(i64::MIN, -1), i64::MIN);
        assert_eq!(int_mod(-7, 2), 1);
        assert_eq!(int_mod(7, -2), -1);
        assert_eq!(int_mod(i64::MIN, -1), 0);
        assert_eq!(float_mod(-7.0, 2.0), 1.0);
        assert_eq!(float_mod(5.5, -2.0), -0.5);
        assert!(float_mod(1.0, 0.0).is_nan());
        assert_eq!(float_mod(1.0, f64::INFINITY), 1.0);
        assert_eq!(float_mod(-1.0, f64::INFINITY), f64::INFINITY);
    }

    #[test]
    fn shifts() {
        assert_eq!(shift_left(1, 63), i64::MIN);
        assert_eq!(shift_left(1, 64), 0);
        assert_eq!(shift_left(-1, -1), i64::MAX);
        assert_eq!(shift_left(-1, -64), 0);
    }

    #[test]
    fn mixed_comparisons() {
        let big = 2f64.powi(63);
        assert!(lt_int_float(i64::MAX, big));
        assert!(!lt_int_float(i64::MIN, -big));
        assert!(le_int_float(i64::MIN, -big));
        assert!(lt_int_float(1, 1.5) && !lt_int_float(2, 1.5));
        assert!(le_int_float(1, 1.0) && !le_int_float(2, 1.5));
        assert!(lt_float_int(1.5, 2) && !lt_float_int(1.5, 1));
        assert!(le_float_int(1.0, 1) && !le_float_int(1.5, 1));
        assert!(!lt_int_float(1, f64::NAN) && !le_float_int(f64::NAN, 1));
        assert!(eq_int_float(3, 3.0) && !eq_int_float(i64::MAX, big));
        // 2^53 + 1 is not equal to the float 2^53.
        assert!(!eq_int_float((1 << 53) + 1, 2f64.powi(53)));
        assert!(lt_float_int(2f64.powi(53), (1 << 53) + 1));
    }
}
