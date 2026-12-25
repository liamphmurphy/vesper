//! Home's quiet local-time landscape: a glow behind a sun or moon, seeded stars and four hills,
//! on a 900x204 canvas anchored to the top-right of Home. The desktop rasterizes [`sky_svg`]; the
//! phone paints [`sc_sky_scene`] natively. Only numeric geometry and colors enter the image, and
//! the seed is fixed, so every client draws the same horizon.
use std::fmt::Write as _;

pub const SKY_WIDTH: f64 = 900.;
pub const SKY_HEIGHT: f64 = 204.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ScSkyPhase {
    Dawn,
    Day,
    Dusk,
    Night,
}

/// The phase for a local hour (0–23): dawn 5–9, day 10–16, dusk 17–20, night otherwise.
#[uniffi::export]
pub fn sc_sky_phase(hour: i8) -> ScSkyPhase {
    match hour {
        5..=9 => ScSkyPhase::Dawn,
        10..=16 => ScSkyPhase::Day,
        17..=20 => ScSkyPhase::Dusk,
        _ => ScSkyPhase::Night,
    }
}

/// How strongly the sky shows behind Home at a content width: full on a wide window, dimmed
/// where it would sit under the greeting and composer.
#[uniffi::export]
pub fn sc_sky_opacity(width: f64) -> f64 {
    if width < 500. {
        0.24
    } else if width < 760. {
        0.55
    } else {
        1.
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScSkyStar {
    pub x: f64,
    pub y: f64,
    pub r: f64,
}

/// One hill filled from the bottom edge: `heights[i]` is the ridge at `x = i * step`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScSkyHill {
    pub color_rgb: u32,
    pub step: f64,
    pub heights: Vec<f64>,
}

/// Everything a shell needs to paint the sky, bottom layer first:
/// 1. the palette background, then a radial gradient at (`glow_x`, `glow_y`) radius `glow_radius`
///    through `glow_rgb` (0), `halo_rgb` (0.22), the palette accent at 43% (0.58) and the
///    background (1);
/// 2. white `stars` at `star_opacity`;
/// 3. the `orb` disc;
/// 4. the `hills`, back to front;
/// 5. a left fade (background from 12% to clear at 57% of the width) and a bottom fade (clear at
///    59% of the height to background at the bottom edge).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScSkyScene {
    pub width: f64,
    pub height: f64,
    pub glow_x: f64,
    pub glow_y: f64,
    pub glow_radius: f64,
    pub glow_rgb: u32,
    pub halo_rgb: u32,
    pub orb_x: f64,
    pub orb_y: f64,
    pub orb_radius: f64,
    pub orb_rgb: u32,
    pub star_opacity: f64,
    pub stars: Vec<ScSkyStar>,
    pub hills: Vec<ScSkyHill>,
}

/// The landscape for a phase and appearance. Deterministic, so shells cache it per
/// (palette revision, phase) and never rebuild it per frame.
#[uniffi::export]
pub fn sc_sky_scene(phase: ScSkyPhase, dark: bool) -> ScSkyScene {
    let (glow, halo, orb) = match phase {
        ScSkyPhase::Dawn => (0xffb39a, 0xc6789c, 0xfff0cd),
        ScSkyPhase::Day => (0xffebc0, 0x8abbea, 0xfff8dd),
        ScSkyPhase::Dusk => (0xff926c, 0x9b5d9c, 0xffddaa),
        ScSkyPhase::Night => (0xa0abef, 0x565696, 0xe9efff),
    };
    // f32 keeps the ridge identical to the desktop's original landscape.
    let mut seed = 1537u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as f32 / u32::MAX as f32
    };
    let mut stars = Vec::new();
    if phase != ScSkyPhase::Day {
        for _ in 0..152 {
            let x = random() * 900.;
            let y = random() * 110.;
            let r = 0.2 + random() * 0.64;
            stars.push(ScSkyStar {
                x: round1(x),
                y: round1(y),
                r: round1(r),
            });
        }
    }
    let colors = if dark {
        [0x815889, 0x54457d, 0x352d60, 0x221f3e]
    } else {
        [0xc69cbb, 0xaea0d0, 0x8689b5, 0x696e96]
    };
    let hills = colors
        .into_iter()
        .enumerate()
        .map(|(i, color_rgb)| {
            let mut noise = 0.;
            let j = i as f32;
            let heights = (0..=900)
                .step_by(2)
                .map(|x| {
                    noise = noise * 0.93 + random() * 3.5 - 1.75;
                    let f = x as f32;
                    round1(
                        95. + 18. * j
                            + 14. * (f * 0.018 + 1.2 * j).sin()
                            + 7.5 * (f * 0.042 + j).sin()
                            + noise
                            + 30. * ((f - 690.) / 67.).cos(),
                    )
                })
                .collect();
            ScSkyHill {
                color_rgb,
                step: 2.,
                heights,
            }
        })
        .collect();
    ScSkyScene {
        width: SKY_WIDTH,
        height: SKY_HEIGHT,
        glow_x: 690.,
        glow_y: 102.,
        glow_radius: 460.,
        glow_rgb: glow,
        halo_rgb: halo,
        orb_x: 690.,
        orb_y: 87.,
        orb_radius: 29.,
        orb_rgb: orb,
        star_opacity: 0.65,
        stars,
        hills,
    }
}

// The desktop wrote one decimal into its SVG; rounding here keeps the native paint the same.
fn round1(v: f32) -> f64 {
    (f64::from(v) * 10.).round() / 10.
}

/// The scene as an SVG document at `scale` device pixels per unit, with the palette's background
/// and accent.
pub fn sky_svg(scene: &ScSkyScene, bg: u32, accent: u32, scale: f64) -> String {
    let (w, h) = (scene.width, scene.height);
    let mut body = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" viewBox="0 0 {w} {h}">
    <defs>
    <radialGradient id="sky" gradientUnits="userSpaceOnUse" cx="{}" cy="{}" r="{}">
    <stop stop-color="#{:06x}"/><stop offset=".22" stop-color="#{:06x}"/>
    <stop offset=".58" stop-color="#{accent:06x}" stop-opacity=".43"/><stop offset="1" stop-color="#{bg:06x}"/></radialGradient>
    <linearGradient id="bottom" x2="0" y2="1"><stop offset=".59" stop-color="#{bg:06x}" stop-opacity="0"/><stop offset="1" stop-color="#{bg:06x}"/></linearGradient>
    <linearGradient id="left"><stop offset=".12" stop-color="#{bg:06x}"/><stop offset=".57" stop-color="#{bg:06x}" stop-opacity="0"/></linearGradient>
    </defs><rect width="{w}" height="{h}" fill="#{bg:06x}"/><rect width="{w}" height="{h}" fill="url(#sky)"/>"##,
        w * scale,
        h * scale,
        scene.glow_x,
        scene.glow_y,
        scene.glow_radius,
        scene.glow_rgb,
        scene.halo_rgb,
    );
    for s in &scene.stars {
        let _ = write!(
            body,
            "<circle cx='{:.1}' cy='{:.1}' r='{:.1}' fill='white' opacity='{}'/>",
            s.x, s.y, s.r, scene.star_opacity
        );
    }
    let _ = write!(
        body,
        "<circle cx='{}' cy='{}' r='{}' fill='#{:06x}'/>",
        scene.orb_x, scene.orb_y, scene.orb_radius, scene.orb_rgb
    );
    for hill in &scene.hills {
        let _ = write!(body, "<path fill='#{:06x}' d='M0 {h}", hill.color_rgb);
        for (i, y) in hill.heights.iter().enumerate() {
            let _ = write!(body, "L{} {y:.1}", i as f64 * hill.step);
        }
        let _ = write!(body, "L{w} {h}Z'/>");
    }
    let _ = write!(
        body,
        "<rect width='{w}' height='{h}' fill='url(#left)'/><rect width='{w}' height='{h}' fill='url(#bottom)'/></svg>"
    );
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_follow_the_local_hour() {
        let phases: Vec<_> = (0..24).map(sc_sky_phase).collect();
        assert_eq!(phases[4], ScSkyPhase::Night);
        assert_eq!(phases[5], ScSkyPhase::Dawn);
        assert_eq!(phases[10], ScSkyPhase::Day);
        assert_eq!(phases[17], ScSkyPhase::Dusk);
        assert_eq!(phases[21], ScSkyPhase::Night);
    }

    #[test]
    fn day_has_no_stars_and_every_hill_spans_the_canvas() {
        for phase in [
            ScSkyPhase::Dawn,
            ScSkyPhase::Day,
            ScSkyPhase::Dusk,
            ScSkyPhase::Night,
        ] {
            let scene = sc_sky_scene(phase, true);
            assert_eq!(scene.stars.is_empty(), phase == ScSkyPhase::Day);
            assert_eq!(scene.hills.len(), 4);
            for hill in &scene.hills {
                assert_eq!(hill.heights.len(), 451);
                assert_eq!((hill.heights.len() - 1) as f64 * hill.step, SKY_WIDTH);
                assert!(hill.heights.iter().all(|y| (0. ..SKY_HEIGHT).contains(y)));
            }
            assert!(scene.stars.iter().all(|s| s.y <= 110. && s.r < 1.));
        }
    }

    #[test]
    fn the_scene_is_seeded_and_only_the_hills_follow_appearance() {
        let (dark, light) = (
            sc_sky_scene(ScSkyPhase::Night, true),
            sc_sky_scene(ScSkyPhase::Night, false),
        );
        assert_eq!(dark, sc_sky_scene(ScSkyPhase::Night, true));
        assert_eq!(dark.stars, light.stars);
        assert_ne!(dark.hills[0].color_rgb, light.hills[0].color_rgb);
        assert_eq!(dark.hills[0].heights, light.hills[0].heights);
    }

    #[test]
    fn opacity_dims_under_the_compact_widths() {
        assert_eq!(sc_sky_opacity(1200.), 1.);
        assert_eq!(sc_sky_opacity(600.), 0.55);
        assert_eq!(sc_sky_opacity(390.), 0.24);
    }

    #[test]
    fn svg_carries_every_layer() {
        let scene = sc_sky_scene(ScSkyPhase::Dusk, true);
        let svg = sky_svg(&scene, 0x14141c, 0xb3a5ff, 2.);
        assert!(
            svg.starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1800" height="408""#)
        );
        assert_eq!(svg.matches("<path ").count(), 4);
        assert_eq!(svg.matches("<circle ").count(), scene.stars.len() + 1);
        assert!(svg.contains("#ff926c") && svg.contains("#b3a5ff"));
    }
}
