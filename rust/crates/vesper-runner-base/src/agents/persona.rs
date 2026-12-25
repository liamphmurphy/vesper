//! The agent palette and the persona of a work record. Agents and personas are one actor
//! (migration 00134).

/// The agent palette (web/styles/tokens.css `--agent-*`, light theme) in
/// `color_index` order: the colour a work record's persona takes, and the
/// hue a persona's runs show.
pub const HUES: [&str; 8] = [
    "#4547c9", "#0b7a6e", "#b42f48", "#1d5fb0", "#8a6100", "#277538", "#a44a18", "#6c3bb8",
];

/// The palette colour for a `color_index` (any integer, wrapped).
pub fn hue_color(i: i32) -> &'static str {
    // HUES has 8 entries, so the index is in 0..8.
    HUES[i.rem_euclid(HUES.len() as i32) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_hue_color_wraps() {
        assert_eq!(hue_color(0), "#4547c9");
        assert_eq!(hue_color(9), "#0b7a6e");
        assert_eq!(hue_color(-1), "#6c3bb8");
    }
}
