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

/// `value` as US-locale currency in `code`, with `fraction` digits ("$1,234.00", "-€4.50"). The
/// symbol is the one the en_US currency formatter picks; a code without one leads the amount, as
/// ICU writes it ("CHF 18,500.00", with a no-break space).
pub(crate) fn currency(value: f64, code: &str, fraction: usize) -> String {
    let fraction = if code == "JPY" { 0 } else { fraction };
    let amount = format!("{:.fraction$}", value.abs());
    let (whole_part, rest) = match amount.split_once('.') {
        Some((w, f)) => (w.to_string(), format!(".{f}")),
        None => (amount.clone(), String::new()),
    };
    let mut grouped_whole = String::new();
    for (i, ch) in whole_part.chars().enumerate() {
        if i > 0 && (whole_part.len() - i) % 3 == 0 {
            grouped_whole.push(',');
        }
        grouped_whole.push(ch);
    }
    let sign = if value < 0.0 && amount.chars().any(|c| c.is_ascii_digit() && c != '0') {
        "-"
    } else {
        ""
    };
    let symbol = match code {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        "CAD" => "CA$",
        "AUD" => "A$",
        "INR" => "₹",
        "CNY" => "CN¥",
        "KRW" => "₩",
        "MXN" => "MX$",
        "BRL" => "R$",
        _ => "",
    };
    if symbol.is_empty() {
        format!("{sign}{code}\u{a0}{grouped_whole}{rest}")
    } else {
        format!("{sign}{symbol}{grouped_whole}{rest}")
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
        assert_eq!(currency(1234.0, "USD", 2), "$1,234.00");
        assert_eq!(currency(18_500.0, "EUR", 0), "€18,500");
        assert_eq!(currency(-4.5, "USD", 2), "-$4.50");
        assert_eq!(currency(18_500.0, "CHF", 2), "CHF\u{a0}18,500.00");
        assert_eq!(whole(2.5), 3);
        assert_eq!(whole(f64::NAN), 0);
    }
}
