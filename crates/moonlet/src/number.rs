//! Numbers as the engine writes them, for host libraries that write
//! numbers as Lua does.
//!
//! (Inside the engine, this is also where numbers are read from strings and
//! where the arithmetic of integers and floats is, as §3.4.1 to §3.4.4 of
//! the manual give them.)

use crate::lexer::is_space;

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
    let sci = format!("{:.*e}", p - 1, f);
    let exp: i64 = sci
        .rsplit_once('e')
        .and_then(|(_, e)| e.parse().ok())
        .unwrap_or(0);
    if exp < p as i64 && exp >= -4 {
        let mut fixed = format!("{:.*}", (p as i64 - 1 - exp) as usize, f);
        if !alt {
            strip_fraction_zeros(&mut fixed);
        } else if !fixed.contains('.') {
            fixed.push('.');
        }
        fixed
    } else {
        let (mantissa, _) = sci.split_once('e').unwrap_or((&sci, "0"));
        let mut mantissa = mantissa.to_string();
        if !alt {
            strip_fraction_zeros(&mut mantissa);
        } else if !mantissa.contains('.') {
            mantissa.push('.');
        }
        format!("{mantissa}{}", exponent_text(exp))
    }
}

/// C's `%.<precision>e`.
pub(crate) fn format_e(f: f64, precision: usize, alt: bool) -> String {
    if !f.is_finite() {
        return non_finite(f);
    }
    let sci = format!("{:.*e}", precision, f);
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i64 = exp.parse().unwrap_or(0);
    let mut mantissa = mantissa.to_string();
    if alt && precision == 0 {
        mantissa.push('.');
    }
    format!("{mantissa}{}", exponent_text(exp))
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

fn exponent_text(exp: i64) -> String {
    let sign = if exp < 0 { '-' } else { '+' };
    format!("e{sign}{:02}", exp.unsigned_abs())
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
