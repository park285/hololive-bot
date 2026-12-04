#[cfg(test)]
mod tests;

pub(super) fn shortest(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some("0".to_owned());
    }
    let (sign, magnitude) = if value < 0.0 {
        ("-", -value)
    } else {
        ("", value)
    };
    let scientific = format!("{magnitude:e}");
    let (mantissa, exponent) = scientific.split_once('e')?;
    let digits = mantissa.replacen('.', "", 1);
    let exponent: i64 = exponent.parse().ok()?;
    let digits = tie_partner(magnitude, &digits, exponent).unwrap_or(digits);
    let text = positioned(&digits, exponent + 1)?;
    Some(format!("{sign}{text}"))
}

fn tie_partner(magnitude: f64, digits: &str, exponent: i64) -> Option<String> {
    if digits.bytes().last()? % 2 == 0 {
        return None;
    }
    let rounded = format!("{magnitude:.precision$e}", precision = digits.len());
    if !rounded.split_once('e')?.0.ends_with('5') {
        return None;
    }
    let head = midpoint_head(magnitude, digits.len(), exponent)?;
    let upper = increment(&head)?;
    let partner = if head == digits {
        upper
    } else if upper == digits {
        head
    } else {
        return None;
    };
    let scale = exponent - i64::try_from(partner.len()).ok()? + 1;
    format!("{partner}e{scale}")
        .parse::<f64>()
        .is_ok_and(|parsed| parsed.to_bits() == magnitude.to_bits())
        .then_some(partner)
}

fn midpoint_head(magnitude: f64, length: usize, exponent: i64) -> Option<String> {
    let exact = format!("{magnitude:.766e}");
    let (mantissa, exact_exponent) = exact.split_once('e')?;
    if exact_exponent.parse::<i64>().ok()? != exponent {
        return None;
    }
    let exact = mantissa.replacen('.', "", 1);
    let (head, tail) = exact.split_at_checked(length)?;
    tail.strip_prefix('5')?
        .bytes()
        .all(|byte| byte == b'0')
        .then(|| head.to_owned())
}

fn increment(digits: &str) -> Option<String> {
    let (rest, last) = digits.split_at_checked(digits.len().checked_sub(1)?)?;
    let last = last.parse::<u8>().ok()?;
    (last < 9).then(|| format!("{rest}{}", last + 1))
}

fn positioned(digits: &str, n: i64) -> Option<String> {
    let k = i64::try_from(digits.len()).ok()?;
    if k <= n && n <= 21 {
        return Some(format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).ok()?)
        ));
    }
    if 0 < n && n <= 21 {
        let split = usize::try_from(n).ok()?;
        return Some(format!("{}.{}", &digits[..split], &digits[split..]));
    }
    if -6 < n && n <= 0 {
        return Some(format!(
            "0.{}{digits}",
            "0".repeat(usize::try_from(-n).ok()?)
        ));
    }
    Some(exponential(digits, n - 1))
}

fn exponential(digits: &str, exponent: i64) -> String {
    let sign = if exponent < 0 { '-' } else { '+' };
    let magnitude = exponent.abs();
    match digits.split_at(1) {
        (lead, "") => format!("{lead}e{sign}{magnitude}"),
        (lead, rest) => format!("{lead}.{rest}e{sign}{magnitude}"),
    }
}
