//! Strict RFC 3339 fast-path timestamp parser shared across shell and domain client crates.

fn parse_digits(b: &[u8], at: usize, count: usize) -> Option<i64> {
    if at + count > b.len() {
        return None;
    }
    let mut value: i64 = 0;
    for &ch in &b[at..at + count] {
        if !ch.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(ch - b'0');
    }
    Some(value)
}

fn days_in_month(month: i64, year: i64) -> i64 {
    match month {
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar (Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Strict RFC 3339 fast-path parser matching Go's `2006-01-02T15:04:05[.fff...](Z|±07:00)`.
/// Fractions are truncated to milliseconds. Lowercase separators or other layouts return `None`.
pub fn parse_rfc3339(input: &str) -> Option<f64> {
    let b = input.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }

    let year = parse_digits(b, 0, 4)?;
    let month = parse_digits(b, 5, 2)?;
    let day = parse_digits(b, 8, 2)?;
    let hour = parse_digits(b, 11, 2)?;
    let minute = parse_digits(b, 14, 2)?;
    let second = parse_digits(b, 17, 2)?;

    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(month, year)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut i = 19;
    let mut millis: i64 = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            if i - start < 3 {
                millis = millis * 10 + i64::from(b[i] - b'0');
            }
            i += 1;
        }
        let count = i - start;
        if count == 0 {
            return None;
        }
        for _ in count..count.max(3) {
            millis *= 10;
        }
    }

    if i >= b.len() {
        return None;
    }

    let offset: i64 = match b[i] {
        b'Z' => {
            i += 1;
            0
        }
        b'+' | b'-' => {
            if b.len() != i + 6 || b[i + 3] != b':' {
                return None;
            }
            let oh = parse_digits(b, i + 1, 2)?;
            let om = parse_digits(b, i + 4, 2)?;
            if oh > 23 || om > 59 {
                return None;
            }
            let sign = if b[i] == b'-' { -1 } else { 1 };
            i += 6;
            (oh * 3600 + om * 60) * sign
        }
        _ => return None,
    };

    if i != b.len() {
        return None;
    }

    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds as f64 + millis as f64 / 1000.0)
}
