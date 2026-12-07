//! `palette`: colors with optional dark variants, and text-on-background pairs to check.

use serde_json::Value;

use super::json::{self, Object};
use crate::rich_blocks::RbError;

/// An sRGB color, components 0–1.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPaletteRgb {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPaletteColor {
    pub name: Option<String>,
    pub role: Option<String>,
    pub light: RbPaletteRgb,
    pub dark: Option<RbPaletteRgb>,
}

/// A text-on-background combination to check, as indexes into the palette's colors.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPalettePair {
    pub foreground: i64,
    pub background: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPalette {
    pub title: Option<String>,
    pub colors: Vec<RbPaletteColor>,
    pub pairs: Vec<RbPalettePair>,
}

#[uniffi::export]
pub fn parse_rb_palette(source: String) -> Result<RbPalette, RbError> {
    let obj = json::object(&source, "palette")?;
    let raw = match obj.get("colors").and_then(Value::as_array) {
        Some(raw) if !raw.is_empty() => raw,
        _ => return Err(RbError::invalid("A palette block needs a colors list.")),
    };
    let colors: Vec<RbPaletteColor> = raw.iter().filter_map(color).collect();
    if colors.is_empty() {
        return Err(RbError::invalid(
            "None of the palette's colors has a valid hex (#RGB or #RRGGBB).",
        ));
    }
    let pairs = obj
        .get("pairs")
        .and_then(Value::as_array)
        .map(|raw| raw.iter().filter_map(|p| pair(p, &colors)).collect())
        .unwrap_or_default();
    Ok(RbPalette {
        title: super::title(&obj),
        colors,
        pairs,
    })
}

/// A bare hex string, or an object with a hex (under `hex`, `light` or `color`) and optionally a
/// name, a role and a dark hex. Only the first non-blank of those keys is tried, as before.
fn color(entry: &Value) -> Option<RbPaletteColor> {
    if let Some(hex) = json::trimmed_string(entry) {
        return rgb(&hex).map(|light| RbPaletteColor {
            name: None,
            role: None,
            light,
            dark: None,
        });
    }
    let color = entry.as_object()?;
    let light = rgb(&json::string(color, &["hex", "light", "color"])?)?;
    Some(RbPaletteColor {
        name: json::string(color, &["name"]),
        role: json::string(color, &["role"]),
        light,
        dark: json::string(color, &["dark", "darkHex"]).and_then(|h| rgb(&h)),
    })
}

/// `["fg", "bg"]` or `{"fg": …, "bg": …}`, each naming a color or giving one's hex.
fn pair(entry: &Value, colors: &[RbPaletteColor]) -> Option<RbPalettePair> {
    let names: Vec<String> = if let Some(arr) = entry.as_array() {
        arr.iter().filter_map(json::trimmed_string).collect()
    } else {
        let pair: &Object = entry.as_object()?;
        let fg = json::string(pair, &["fg", "foreground", "text"])?;
        let bg = json::string(pair, &["bg", "background"])?;
        vec![fg, bg]
    };
    if names.len() < 2 {
        return None;
    }
    Some(RbPalettePair {
        foreground: color_index(colors, &names[0])?,
        background: color_index(colors, &names[1])?,
    })
}

/// A color by name (any case), else by hex for a pair that names one directly.
fn color_index(colors: &[RbPaletteColor], name: &str) -> Option<i64> {
    let key = json::trim_horizontal(name).to_lowercase();
    let index = colors
        .iter()
        .position(|c| c.name.as_ref().is_some_and(|n| n.to_lowercase() == key))
        .or_else(|| {
            let rgb = rgb(name)?;
            colors.iter().position(|c| c.light == rgb)
        })?;
    i64::try_from(index).ok()
}

/// "#RGB" or "#RRGGBB", any case, "#" optional; nil for anything else.
fn rgb(raw: &str) -> Option<RbPaletteRgb> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    // Swift counted Characters and took only ASCII hex digits, so a non-ASCII digit, or one
    // carrying a combining mark, fails either way.
    if !matches!(digits.len(), 3 | 6) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = if digits.len() == 3 {
        digits.chars().flat_map(|c| [c, c]).collect()
    } else {
        digits.to_string()
    };
    let value = u32::from_str_radix(&full, 16).ok()?;
    let channel = |shift: u32| f64::from((value >> shift) & 0xFF) / 255.0;
    Some(RbPaletteRgb {
        red: channel(16),
        green: channel(8),
        blue: channel(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<RbPalette, String> {
        parse_rb_palette(source.to_string()).map_err(|e| e.to_string())
    }

    fn pair(foreground: i64, background: i64) -> RbPalettePair {
        RbPalettePair {
            foreground,
            background,
        }
    }

    /// "#RRGGBB" back from the components, as the Swift spec's `hex` prints it.
    fn hex(c: &RbPaletteRgb) -> String {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!(
            "#{:02X}{:02X}{:02X}",
            byte(c.red),
            byte(c.green),
            byte(c.blue)
        )
    }

    #[test]
    fn parses_playbook_example() {
        let spec = parse(r##"{"title":"Accent set","colors":[{"name":"Accent","hex":"#6B4EFF","dark":"#8F7BFF","role":"accent"},{"name":"Ink","hex":"#1D1D1F","dark":"#F5F5F7","role":"text"},{"name":"Paper","hex":"#FFFFFF","dark":"#1C1C1E","role":"background"},{"name":"Warning","hex":"#9A6700"}],"pairs":[["Ink","Paper"],["Accent","Paper"],["Warning","Paper"]]}"##).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Accent set"));
        assert_eq!(spec.colors.len(), 4);
        assert_eq!(hex(spec.colors[0].dark.as_ref().unwrap()), "#8F7BFF");
        assert_eq!(spec.colors[1].role.as_deref(), Some("text"));
        assert_eq!(hex(&spec.colors[1].light), "#1D1D1F");
        assert_eq!(spec.colors[3].dark, None);
        assert_eq!(spec.pairs, [pair(1, 2), pair(0, 2), pair(3, 2)]);
    }

    // From the Swift `testHexNormalization` and the hex half of `testContrastRatiosAndLevels`.
    #[test]
    fn hex_normalization() {
        let norm = |raw: &str| rgb(raw).map(|c| hex(&c));
        assert_eq!(norm("#fff").as_deref(), Some("#FFFFFF"));
        assert_eq!(norm("a1b").as_deref(), Some("#AA11BB"));
        assert_eq!(norm(" 6b4eff ").as_deref(), Some("#6B4EFF"));
        assert_eq!(norm("\n#767676\t").as_deref(), Some("#767676"));
        assert_eq!(
            rgb("#767676"),
            Some(RbPaletteRgb {
                red: 118.0 / 255.0,
                green: 118.0 / 255.0,
                blue: 118.0 / 255.0
            })
        );
        for bad in [
            "#12345",
            "#GGGGGG",
            "red",
            "##fff",
            "#ｆｆｆ",
            "#f\u{301}ff",
            "+fff",
            "",
        ] {
            assert_eq!(rgb(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn drops_invalid_colors_and_unknown_pairs() {
        let spec = parse(r##"{"colors":[{"name":"Bad","hex":"#12"},{"name":"Fg","hex":"000"},"#fff",{"name":"Odd","hex":"#123456","dark":"nope"}],"pairs":[["Fg","Missing"],["fg","#FFFFFF"],{"fg":"Odd","bg":"Fg"},["Fg"]]}"##).unwrap();
        let names: Vec<_> = spec.colors.iter().map(|c| c.name.as_deref()).collect();
        assert_eq!(names, [Some("Fg"), None, Some("Odd")]);
        assert_eq!(hex(&spec.colors[1].light), "#FFFFFF");
        assert_eq!(spec.colors[2].dark, None);
        assert_eq!(spec.pairs, [pair(0, 1), pair(2, 0)]);
    }

    #[test]
    fn only_the_first_given_hex_key_is_tried() {
        let spec = parse(r##"{"colors":[{"hex":"bat","light":"#000"},{"light":"#000","color":"#fff","darkHex":"#111"},"  "]}"##).unwrap();
        assert_eq!(spec.colors.len(), 1);
        assert_eq!(hex(&spec.colors[0].light), "#000000");
        assert_eq!(hex(spec.colors[0].dark.as_ref().unwrap()), "#111111");
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse("{}").unwrap_err(),
            "A palette block needs a colors list."
        );
        assert_eq!(
            parse(r#"{"colors":[]}"#).unwrap_err(),
            "A palette block needs a colors list."
        );
        assert_eq!(
            parse(r#"{"colors":[{"hex":"zz"}]}"#).unwrap_err(),
            "None of the palette's colors has a valid hex (#RGB or #RRGGBB)."
        );
    }
}
