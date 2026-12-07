//! Theme color hex parsing and typography metrics (`ThemeTokens.swift`).

/// RGBA color components in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavRgba {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}

/// Typography metrics at scale 1.0 (`size` px, CSS `weight`, `line_height` multiple).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavTextStyleMetrics {
    pub size: f64,
    pub weight: i64,
    pub line_height: f64,
}

/// Parses `#RRGGBB` or `#RRGGBBAA` into normalized RGBA components.
#[uniffi::export]
pub fn sh_nav_parse_hex_rgba(hex: String) -> Option<ShNavRgba> {
    let digits = hex.strip_prefix('#')?;
    if digits.len() != 6 && digits.len() != 8 {
        return None;
    }
    let value = u64::from_str_radix(digits, 16).ok()?;
    let has_alpha = digits.len() == 8;
    let rgb = if has_alpha { value >> 8 } else { value };
    Some(ShNavRgba {
        red: ((rgb >> 16) & 0xff) as f64 / 255.0,
        green: ((rgb >> 8) & 0xff) as f64 / 255.0,
        blue: (rgb & 0xff) as f64 / 255.0,
        alpha: if has_alpha {
            (value & 0xff) as f64 / 255.0
        } else {
            1.0
        },
    })
}

/// Returns typography metrics for a `ThemeTokens.TextStyle` raw value.
#[uniffi::export]
pub fn sh_nav_text_style_metrics(style: String) -> ShNavTextStyleMetrics {
    match style.as_str() {
        "display" => ShNavTextStyleMetrics {
            size: 26.0,
            weight: 600,
            line_height: 1.2,
        },
        "title" => ShNavTextStyleMetrics {
            size: 19.0,
            weight: 600,
            line_height: 1.3,
        },
        "heading" => ShNavTextStyleMetrics {
            size: 14.0,
            weight: 600,
            line_height: 1.45,
        },
        "reading" => ShNavTextStyleMetrics {
            size: 14.0,
            weight: 400,
            line_height: 1.65,
        },
        "chat" => ShNavTextStyleMetrics {
            size: 15.0,
            weight: 400,
            line_height: 1.6,
        },
        "small" => ShNavTextStyleMetrics {
            size: 12.0,
            weight: 400,
            line_height: 1.45,
        },
        "micro" => ShNavTextStyleMetrics {
            size: 10.0,
            weight: 600,
            line_height: 1.2,
        },
        "mono" => ShNavTextStyleMetrics {
            size: 12.0,
            weight: 400,
            line_height: 1.45,
        },
        _ => ShNavTextStyleMetrics {
            size: 13.0,
            weight: 400,
            line_height: 1.45,
        },
    }
}

/// Computes extra line spacing in points for a style at the given scale factor.
#[uniffi::export]
pub fn sh_nav_text_line_spacing(style: String, scale: f64) -> f64 {
    let m = sh_nav_text_style_metrics(style);
    let size = m.size * scale;
    (size * m.line_height - size * 1.2).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_rgba_and_text_metrics() {
        let c = sh_nav_parse_hex_rgba("#ff800080".into()).unwrap();
        assert!((c.red - 1.0).abs() < 1e-6);
        assert!((c.green - 128.0 / 255.0).abs() < 1e-6);
        assert!((c.blue - 0.0).abs() < 1e-6);
        assert!((c.alpha - 128.0 / 255.0).abs() < 1e-6);
        assert!(sh_nav_parse_hex_rgba("#fff".into()).is_none());

        let m = sh_nav_text_style_metrics("chat".into());
        assert_eq!(m.size, 15.0);
        assert!((sh_nav_text_line_spacing("chat".into(), 1.0) - 6.0).abs() < 1e-6);
        assert_eq!(sh_nav_text_line_spacing("display".into(), 1.0), 0.0);
    }
}
