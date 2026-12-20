//! The harmless part of the os library: `time`,
//! `clock`, `date`, `difftime`. No files, no processes, no environment.
//! Off by default (`StdLib::OS`).
//!
//! The standard library knows no time zones, so local time is UTC here:
//! `os.date("%H")` and `os.date("!%H")` agree.

use super::Bytes;
use super::{new_lib, set_field};
use crate::heap::HeldStr;
use crate::value::*;
use crate::vm::{Args, Builtin, Flow, RtError, Vm};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(super) fn open(vm: &mut Vm) -> Result<(), RtError> {
    #[allow(unused_mut)]
    let mut funcs: Vec<(&'static str, Builtin)> = vec![
        ("time", time),
        ("clock", clock),
        ("date", date),
        ("difftime", difftime),
    ];
    funcs.push(("setlocale", setlocale));
    new_lib(vm, "os", &funcs)?;
    vm.started = Some(Instant::now());
    Ok(())
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

struct Tm {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    min: i64,
    sec: i64,
    wday: i64,
    yday: i64,
}

fn broken_down(t: i64) -> Tm {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Tm {
        year,
        month,
        day,
        hour: secs / 3600,
        min: secs % 3600 / 60,
        sec: secs % 60,
        // 1970-01-01 was a Thursday (4).
        wday: (days + 4).rem_euclid(7),
        yday: days - days_from_civil(year, 1, 1) + 1,
    }
}

/// Whether a date can be represented as C's broken-down time holds it:
/// its year, less 1900, in a C `int`, as C Lua requires of what `os.date`
/// shows and what `os.time` normalizes.
fn representable(tm: &Tm) -> bool {
    i32::try_from(tm.year - 1900).is_ok()
}

fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// A field of a date table, with its default.
fn field(
    vm: &Vm,
    t: TableRef,
    name: &str,
    default: Option<i64>,
    delta: i64,
) -> Result<i64, RtError> {
    let key = match vm.heap.str_ref(name.as_bytes()) {
        Some(k) => Value::Str(k),
        None => Value::Nil,
    };
    let v = vm.raw_get(t, key);
    // As C Lua's `getfield`: an integer, or what converts to one (a float
    // with an integral value, a numeric string), that fits a C `int` once
    // `delta` is taken off.
    let n = match v {
        Value::Str(_) => vm.to_number(v),
        other => Some(other),
    };
    let res = match n {
        Some(Value::Int(i)) => Some(i),
        Some(Value::Float(f)) => crate::number::float_to_int(f),
        _ => None,
    };
    match res {
        Some(res) => {
            let fits = if res >= 0 {
                res - delta <= i64::from(i32::MAX)
            } else {
                i64::from(i32::MIN) + delta <= res
            };
            if !fits {
                return Err(vm.rt_msg(format!("field '{name}' is out-of-bound")));
            }
            Ok(res - delta)
        }
        None if !v.is_nil() => Err(vm.rt_msg(format!("field '{name}' is not an integer"))),
        None => match default {
            Some(d) => Ok(d),
            None => Err(vm.rt_msg(format!("field '{name}' missing in date table"))),
        },
    }
}

fn time(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    if vm.arg(&a, 0).is_nil() {
        return vm.ret(&a, &[Value::Int(now())]);
    }
    let t = vm.check_table(&a, 0)?;
    let year = field(vm, t, "year", None, 1900)? + 1900;
    let month = field(vm, t, "month", None, 1)? + 1;
    let day = field(vm, t, "day", None, 0)?;
    let hour = field(vm, t, "hour", Some(12), 0)?;
    let min = field(vm, t, "min", Some(0), 0)?;
    let sec = field(vm, t, "sec", Some(0), 0)?;
    // Months beyond 1..12 carry into years, as C's mktime normalizes.
    let m0 = month - 1;
    let y = year + m0.div_euclid(12);
    let m = m0.rem_euclid(12) + 1;
    let days = days_from_civil(y, m, 1) + (day - 1);
    let total = days
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(hour.checked_mul(3600)?))
        .and_then(|s| s.checked_add(min.checked_mul(60)?))
        .and_then(|s| s.checked_add(sec));
    match total.map(|time| (time, broken_down(time))) {
        Some((time, tm)) if representable(&tm) => {
            // As C Lua: the table gets the normalized date back.
            for (name, v) in [
                ("year", tm.year),
                ("month", tm.month),
                ("day", tm.day),
                ("hour", tm.hour),
                ("min", tm.min),
                ("sec", tm.sec),
                ("yday", tm.yday),
                ("wday", tm.wday + 1),
            ] {
                set_field(vm, t, name, Value::Int(v))?;
            }
            set_field(vm, t, "isdst", Value::Bool(false))?;
            vm.ret(&a, &[Value::Int(time)])
        }
        _ => Err(vm.rt_msg("time result cannot be represented in this installation")),
    }
}

fn clock(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // The standard library has no process CPU time: the time since the
    // library opened stands for it.
    let secs = vm.started.map_or(0.0, |s| s.elapsed().as_secs_f64());
    vm.ret(&a, &[Value::Float(secs)])
}

fn difftime(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    // Both required in Lua 5.4.
    let t2 = vm.check_int(&a, 0)?;
    let t1 = vm.check_int(&a, 1)?;
    vm.ret(&a, &[Value::Float(t2 as f64 - t1 as f64)])
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Whether year `y` has 53 ISO weeks: it starts on a Thursday, or is a
/// leap year starting on a Wednesday.
fn long_iso_year(y: i64) -> bool {
    let p = |y: i64| (y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)).rem_euclid(7);
    p(y) == 4 || p(y - 1) == 3
}

/// The ISO 8601 week-based year and week of a date (`%G`, `%V`).
fn iso_week(tm: &Tm) -> (i64, i64) {
    let wd = if tm.wday == 0 { 7 } else { tm.wday };
    let week = (tm.yday - wd + 10).div_euclid(7);
    if week < 1 {
        let y = tm.year - 1;
        (y, if long_iso_year(y) { 53 } else { 52 })
    } else if week == 53 && !long_iso_year(tm.year) {
        (tm.year + 1, 1)
    } else {
        (tm.year, week)
    }
}

/// C's `strftime` in the "C" locale, for the conversions Lua allows (C99:
/// with the `E` and `O` modifiers, which change nothing in that locale).
/// `utc`: a `!` format, whose zone glibc names "GMT".
fn strftime(
    vm: &mut Vm,
    a: &Args,
    fmt: &[u8],
    tm: &Tm,
    utc: bool,
    out: &mut Bytes,
) -> Result<(), RtError> {
    // As C Lua: the message quotes the rest of the format, a C string.
    let invalid = |vm: &Vm, rest: &[u8]| {
        vm.arg_error(
            a,
            0,
            format_args!(
                "invalid conversion specifier '%{}'",
                crate::text::quoted_name(rest)
            ),
        )
    };
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != b'%' {
            out.push(vm, c)?;
            continue;
        }
        let Some(&first) = fmt.get(i) else {
            return Err(invalid(vm, b""));
        };
        let conv = match (first, fmt.get(i + 1).copied()) {
            (b'E', Some(c @ (b'c' | b'C' | b'x' | b'X' | b'y' | b'Y'))) => {
                i += 2;
                c
            }
            (
                b'O',
                Some(
                    c @ (b'd' | b'e' | b'H' | b'I' | b'm' | b'M' | b'S' | b'u' | b'U' | b'V' | b'w'
                    | b'W' | b'y'),
                ),
            ) => {
                i += 2;
                c
            }
            (b'E' | b'O', _) => return Err(invalid(vm, &fmt[i..])),
            (c, _) => {
                i += 1;
                c
            }
        };
        let iso_wd = (tm.wday + 6) % 7;
        let text = match conv {
            b'a' => DAYS[tm.wday as usize][..3].to_string(),
            b'A' => DAYS[tm.wday as usize].to_string(),
            b'b' | b'h' => MONTHS[(tm.month - 1) as usize][..3].to_string(),
            b'B' => MONTHS[(tm.month - 1) as usize].to_string(),
            b'c' => format!(
                "{} {} {:2} {:02}:{:02}:{:02} {}",
                &DAYS[tm.wday as usize][..3],
                &MONTHS[(tm.month - 1) as usize][..3],
                tm.day,
                tm.hour,
                tm.min,
                tm.sec,
                tm.year
            ),
            b'C' => format!("{:02}", tm.year.div_euclid(100)),
            b'd' => format!("{:02}", tm.day),
            b'D' | b'x' => format!(
                "{:02}/{:02}/{:02}",
                tm.month,
                tm.day,
                tm.year.rem_euclid(100)
            ),
            b'e' => format!("{:2}", tm.day),
            b'F' => format!("{}-{:02}-{:02}", tm.year, tm.month, tm.day),
            b'H' => format!("{:02}", tm.hour),
            b'I' => format!("{:02}", if tm.hour % 12 == 0 { 12 } else { tm.hour % 12 }),
            b'j' => format!("{:03}", tm.yday),
            b'm' => format!("{:02}", tm.month),
            b'M' => format!("{:02}", tm.min),
            b'n' => "\n".to_string(),
            b'p' => if tm.hour < 12 { "AM" } else { "PM" }.to_string(),
            b'r' => format!(
                "{:02}:{:02}:{:02} {}",
                if tm.hour % 12 == 0 { 12 } else { tm.hour % 12 },
                tm.min,
                tm.sec,
                if tm.hour < 12 { "AM" } else { "PM" }
            ),
            b'R' => format!("{:02}:{:02}", tm.hour, tm.min),
            b'S' => format!("{:02}", tm.sec),
            b't' => "\t".to_string(),
            b'T' | b'X' => format!("{:02}:{:02}:{:02}", tm.hour, tm.min, tm.sec),
            b'u' => format!("{}", if tm.wday == 0 { 7 } else { tm.wday }),
            b'w' => format!("{}", tm.wday),
            b'U' => format!("{:02}", (tm.yday - 1 + 7 - tm.wday).div_euclid(7)),
            b'W' => format!("{:02}", (tm.yday - 1 + 7 - iso_wd).div_euclid(7)),
            b'V' => format!("{:02}", iso_week(tm).1),
            b'G' => format!("{}", iso_week(tm).0),
            b'g' => format!("{:02}", iso_week(tm).0.rem_euclid(100)),
            b'y' => format!("{:02}", tm.year.rem_euclid(100)),
            b'Y' => format!("{}", tm.year),
            b'z' => "+0000".to_string(),
            b'Z' => if utc { "GMT" } else { "UTC" }.to_string(),
            b'%' => "%".to_string(),
            _ => return Err(invalid(vm, &fmt[i - 1..])),
        };
        out.append(vm, text.as_bytes())?;
    }
    Ok(())
}

fn date(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let fmt = vm.opt_str(&a, 0)?.unwrap_or_else(|| HeldStr::new(b"%c"));
    vm.charge_scan(fmt.len())?;
    let t = if vm.arg(&a, 1).is_nil() {
        now()
    } else {
        vm.check_int(&a, 1)?
    };
    let utc = fmt.starts_with(b"!");
    let fmt: &[u8] = fmt.strip_prefix(b"!").unwrap_or(&fmt);
    let tm = broken_down(t);
    if !representable(&tm) {
        return Err(vm.rt_msg("date result cannot be represented in this installation"));
    }
    if fmt.starts_with(b"*t") {
        let table = vm.heap.new_table(0, 9)?;
        for (name, v) in [
            ("year", tm.year),
            ("month", tm.month),
            ("day", tm.day),
            ("hour", tm.hour),
            ("min", tm.min),
            ("sec", tm.sec),
            ("wday", tm.wday + 1),
            ("yday", tm.yday),
        ] {
            set_field(vm, table, name, Value::Int(v))?;
        }
        set_field(vm, table, "isdst", Value::Bool(false))?;
        return vm.ret(&a, &[Value::Table(table)]);
    }
    let mut out = Bytes::default();
    strftime(vm, &a, fmt, &tm, utc, &mut out)?;
    let s = vm.new_string(&out)?;
    vm.ret(&a, &[s])
}

/// `os.setlocale([locale [, category]])`: moonlet knows the "C" locale
/// alone (a process's locale is no state's to change), so it is the answer
/// to a query and the only one that can be set, and others fail, as when a
/// locale is not installed. The suite's files then skip their tests of
/// other locales, as they are written to.
fn setlocale(vm: &mut Vm, a: Args) -> Result<Flow, RtError> {
    let locale = vm.opt_str(&a, 0)?;
    let category = vm.opt_str(&a, 1)?;
    if let Some(c) = &category {
        let known: [&[u8]; 6] = [
            b"all",
            b"collate",
            b"ctype",
            b"monetary",
            b"numeric",
            b"time",
        ];
        if !known.contains(&&c[..]) {
            let msg = format_args!("invalid option '{}'", crate::text::quoted_name(c));
            return Err(vm.arg_error(&a, 1, msg));
        }
    }
    let c = match locale.as_deref() {
        None | Some(b"" | b"C" | b"POSIX") => vm.new_string(b"C")?,
        Some(_) => Value::Nil,
    };
    vm.ret(&a, &[c])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        for d in [-1_000_000, -1, 0, 59, 60, 11016, 20000, 1_000_000] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        let tm = broken_down(1_700_000_000);
        assert_eq!(
            (tm.year, tm.month, tm.day, tm.hour, tm.min, tm.sec, tm.wday),
            (2023, 11, 14, 22, 13, 20, 2)
        );
    }
}
