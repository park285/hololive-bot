use std::fmt::Write as _;
use std::time::Duration;

const NANOS_PER_MICRO: u128 = 1_000;
const NANOS_PER_MILLI: u128 = 1_000_000;
const NANOS_PER_SEC: u128 = 1_000_000_000;
const NANOS_PER_MIN: u128 = 60 * NANOS_PER_SEC;
const NANOS_PER_HOUR: u128 = 60 * NANOS_PER_MIN;
const MAX_FRACTION_DIGITS: usize = 10;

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
    let _ = write!(out, ".{frac:0width$}");
    out.truncate(out.trim_end_matches('0').len());
}

pub fn parse(text: &str) -> Option<i64> {
    let (neg, mut rest) = strip_sign(text);
    if rest == "0" {
        return Some(0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total = 0_u64;
    while !rest.is_empty() {
        let (part, next) = parse_segment(rest)?;
        total = total.checked_add(part)?;
        rest = next;
    }
    if neg {
        0_i64.checked_sub_unsigned(total)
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

fn parse_segment(input: &str) -> Option<(u64, &str)> {
    let (whole, rest) = leading_digits(input);
    let (fraction, rest) = rest.strip_prefix('.').map_or(("", rest), leading_digits);
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let (unit, rest) = parse_unit(rest)?;
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<u128>().ok()?
    };
    let nanos = fraction
        .bytes()
        .take(MAX_FRACTION_DIGITS)
        .rev()
        .fold(0, |carry, digit| {
            (u128::from(digit - b'0') * unit + carry) / 10
        });
    let value = whole.checked_mul(unit)?.checked_add(nanos)?;
    Some((u64::try_from(value).ok()?, rest))
}

fn leading_digits(text: &str) -> (&str, &str) {
    text.split_at(text.bytes().take_while(u8::is_ascii_digit).count())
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
    UNITS
        .into_iter()
        .find_map(|(unit, nanos)| input.strip_prefix(unit).map(|rest| (nanos, rest)))
}
