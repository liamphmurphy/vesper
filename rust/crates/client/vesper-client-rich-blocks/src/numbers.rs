//! Number formatting the cards share, fixed to US English so every platform and the tests agree.

/// `value` with up to `max_fraction` decimals, trailing zeros dropped and US grouping ("1,250.5"),
/// as Foundation's decimal formatter writes it (ties to even).
pub(crate) fn grouped(value: f64, max_fraction: usize) -> String {
    let fixed = format!("{value:.max_fraction$}");
    let fixed = if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.')
    } else {
        fixed.as_str()
    };
    let (sign, digits) = match fixed.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", fixed),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (digits, None),
    };
    let mut out = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let sign = if out == "0" && fraction.is_none() {
        ""
    } else {
        sign
    };
    match fraction {
        Some(f) => format!("{sign}{out}.{f}"),
        None => format!("{sign}{out}"),
    }
}

/// `value` rounded half away from zero, clamped so the conversion is always defined; NaN is 0.
pub(crate) fn whole(value: f64) -> i64 {
    if value.is_nan() {
        0
    } else {
        value.round().clamp(-9e18, 9e18) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_the_us_decimal_formatter() {
        assert_eq!(grouped(1250.0, 2), "1,250");
        assert_eq!(grouped(1_234_567.125, 2), "1,234,567.12");
        assert_eq!(grouped(0.5, 2), "0.5");
        assert_eq!(grouped(-1500.25, 2), "-1,500.25");
        assert_eq!(grouped(18_500.0, 0), "18,500");
        assert_eq!(whole(2.5), 3);
        assert_eq!(whole(f64::NAN), 0);
    }
}
