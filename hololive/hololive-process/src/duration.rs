use std::fmt::Write as _;
use std::time::Duration;

const NANOS_PER_MICRO: u128 = 1_000;
const NANOS_PER_MILLI: u128 = 1_000_000;
const NANOS_PER_SEC: u128 = 1_000_000_000;
const NANOS_PER_MIN: u128 = 60 * NANOS_PER_SEC;
const NANOS_PER_HOUR: u128 = 60 * NANOS_PER_MIN;
const MAX_ABS_NEG_NANOS: u128 = (i64::MAX as u128) + 1;

pub fn format(duration: Duration) -> String {
    let nanos = duration.as_nanos();
    if nanos == 0 {
        return "0s".to_owned();
    }
    if nanos < NANOS_PER_SEC {
        return format_subsecond(nanos);
    }
    let hours = nanos / NANOS_PER_HOUR;
    let minutes = (nanos % NANOS_PER_HOUR) / NANOS_PER_MIN;
    let seconds = (nanos % NANOS_PER_MIN) / NANOS_PER_SEC;
    let frac = nanos % NANOS_PER_SEC;
    let mut out = String::new();
    if hours > 0 {
        let _ = write!(out, "{hours}h{minutes}m");
    } else if minutes > 0 {
        let _ = write!(out, "{minutes}m");
    }
    let _ = write!(out, "{seconds}");
    push_fraction(&mut out, frac, 9);
    out.push('s');
    out
}

fn format_subsecond(nanos: u128) -> String {
    if nanos < NANOS_PER_MICRO {
        return format!("{nanos}ns");
    }
    let (scale, width, unit) = if nanos < NANOS_PER_MILLI {
        (NANOS_PER_MICRO, 3, "µs")
    } else {
        (NANOS_PER_MILLI, 6, "ms")
    };
    let mut out = (nanos / scale).to_string();
    push_fraction(&mut out, nanos % scale, width);
    out.push_str(unit);
    out
}

fn push_fraction(out: &mut String, frac: u128, width: usize) {
    if frac == 0 {
        return;
    }
    let digits = format!("{frac:0width$}");
    out.push('.');
    out.push_str(digits.trim_end_matches('0'));
}

pub fn parse(text: &str) -> Option<i64> {
    let (neg, mut rest) = strip_sign(text);
    if matches!(rest, "0" | "+0" | "-0") || rest.is_empty() {
        return (text == "0" || text == "+0" || text == "-0").then_some(0);
    }
    let mut total: u128 = 0;
    let limit = if neg {
        MAX_ABS_NEG_NANOS
    } else {
        i64::MAX as u128
    };
    while !rest.is_empty() {
        let (part, next) = parse_segment(rest, limit)?;
        total = total.checked_add(part).filter(|&v| v <= limit)?;
        rest = next;
    }
    if neg {
        if total == MAX_ABS_NEG_NANOS {
            Some(i64::MIN)
        } else {
            i64::try_from(total).ok().map(|v| -v)
        }
    } else {
        i64::try_from(total).ok()
    }
}

fn strip_sign(text: &str) -> (bool, &str) {
    if let Some(rest) = text.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix('+') {
        (false, rest)
    } else {
        (false, text)
    }
}

struct ParsedNumber<'a> {
    whole: u128,
    frac: u128,
    scale: u128,
    rest: &'a str,
}

struct Digits<'a> {
    value: u128,
    rest: &'a str,
    non_empty: bool,
}

fn parse_segment(input: &str, limit: u128) -> Option<(u128, &str)> {
    let parsed = parse_number(input, limit)?;
    let (unit_ns, rest) = parse_unit(parsed.rest)?;
    let whole_ns = parsed.whole.checked_mul(unit_ns).filter(|&v| v <= limit)?;
    let frac_ns = parsed.frac.checked_mul(unit_ns)? / parsed.scale;
    let total = whole_ns.checked_add(frac_ns).filter(|&v| v <= limit)?;
    Some((total, rest))
}

fn parse_number(input: &str, limit: u128) -> Option<ParsedNumber<'_>> {
    let int_part = read_digits(input, limit)?;
    let Some(after_dot) = int_part.rest.strip_prefix('.') else {
        return int_part.non_empty.then_some(ParsedNumber {
            whole: int_part.value,
            frac: 0,
            scale: 1,
            rest: int_part.rest,
        });
    };
    let (frac, scale, rest, has_frac) = read_fraction(after_dot);
    (int_part.non_empty || has_frac).then_some(ParsedNumber {
        whole: int_part.value,
        frac,
        scale,
        rest,
    })
}

fn read_digits(input: &str, limit: u128) -> Option<Digits<'_>> {
    let mut value: u128 = 0;
    let mut count = 0;
    for byte in input.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u128::from(byte - b'0'))
            .filter(|&v| v <= limit)?;
        count += 1;
    }
    Some(Digits {
        value,
        rest: &input[count..],
        non_empty: count > 0,
    })
}

fn read_fraction(input: &str) -> (u128, u128, &str, bool) {
    let mut frac: u128 = 0;
    let mut scale: u128 = 1;
    let mut count = 0;
    for byte in input.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        if scale <= 1_000_000_000 {
            frac = frac * 10 + u128::from(byte - b'0');
            scale *= 10;
        }
        count += 1;
    }
    (frac, scale, &input[count..], count > 0)
}

fn parse_unit(input: &str) -> Option<(u128, &str)> {
    const UNITS: [(&str, u128); 8] = [
        ("ns", 1),
        ("us", NANOS_PER_MICRO),
        ("µs", NANOS_PER_MICRO),
        ("μs", NANOS_PER_MICRO),
        ("ms", NANOS_PER_MILLI),
        ("s", NANOS_PER_SEC),
        ("m", NANOS_PER_MIN),
        ("h", NANOS_PER_HOUR),
    ];
    for (suffix, nanos) in UNITS {
        if let Some(rest) = input.strip_prefix(suffix) {
            return Some((nanos, rest));
        }
    }
    None
}
