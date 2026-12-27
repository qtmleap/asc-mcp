//! Exact fixed-point numbers for report amounts. No floating point is used.
const FRACTION: usize = 9;
const SCALE: i128 = 1_000_000_000;
const MAX_DIGITS: usize = 24;

/// `[+-]digits[.digits]` scaled by 10^9; anything else is `None`.
pub(super) fn parse(text: &str) -> Option<i128> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let plain = |s: &str| s.bytes().all(|c| c.is_ascii_digit());
    if whole.len() + fraction.len() == 0
        || whole.len() > MAX_DIGITS
        || fraction.len() > FRACTION
        || !plain(whole)
        || !plain(fraction)
    {
        return None;
    }
    let whole: i128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let fraction: i128 = format!("{fraction:0<FRACTION$}").parse().ok()?;
    let value = whole.checked_mul(SCALE)?.checked_add(fraction)?;
    Some(if negative { -value } else { value })
}
pub(super) fn is_integer(value: i128) -> bool {
    value % SCALE == 0
}
/// `amount * count`, where `count` must be a whole number.
pub(super) fn times(amount: i128, count: i128) -> Option<i128> {
    is_integer(count)
        .then(|| amount.checked_mul(count / SCALE))
        .flatten()
}
pub(super) fn format(value: i128) -> String {
    let sign = if value < 0 { "-" } else { "" };
    let value = value.unsigned_abs();
    let scale = SCALE.unsigned_abs();
    let (whole, fraction) = (value / scale, value % scale);
    if fraction == 0 {
        return format!("{sign}{whole}");
    }
    let fraction = format!("{fraction:0>FRACTION$}");
    format!("{sign}{whole}.{}", fraction.trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_round_trip_and_arithmetic() {
        let a = parse("0.1").unwrap() + parse("0.2").unwrap();
        assert_eq!(format(a), "0.3");
        assert_eq!(format(parse("-12.500").unwrap()), "-12.5");
        assert_eq!(format(parse(".07").unwrap()), "0.07");
        let product = times(parse("0.70").unwrap(), parse("-3").unwrap()).unwrap();
        assert_eq!(format(product), "-2.1");
        assert!(times(parse("1").unwrap(), parse("1.5").unwrap()).is_none());
        for bad in ["", "-", ".", "1,000", "1e3", " 1", "0.0000000001", "NaN"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }
}
