//! Port of `server/internal/deck/templates.go`: built-in themes, layout
//! placeholders, new decks and the WCAG contrast ratio.

use std::collections::BTreeMap;

use vesper_core::error::AppError;

use super::schema::{
    Asset, Deck, Element, Frame, HEIGHT, LAYOUTS, Paragraph, Run, SCHEMA, Size, Slide,
    THEME_COLORS, Theme, WIDTH, invalid, new_id,
};

/// A built-in theme. The web app's theme picker lists the same names and
/// colours (`web/lib/slides/themes.ts`).
#[derive(Debug, Clone, Copy)]
pub struct ThemeDef {
    pub key: &'static str,
    pub name: &'static str,
    pub heading_font: &'static str,
    pub body_font: &'static str,
    /// In [`THEME_COLORS`] order: background, text, heading, accent, accent2, muted, surface.
    pub colors: [&'static str; 7],
}

/// The built-in themes, in the order the theme menu lists them
/// ([`THEME_ORDER`]).
pub const THEMES: &[ThemeDef] = &[
    ThemeDef {
        key: "light",
        name: "Light",
        heading_font: "sans",
        body_font: "sans",
        colors: [
            "#FFFFFF", "#1F2328", "#111418", "#3B6FE0", "#E8A33D", "#5F6673", "#F3F5F9",
        ],
    },
    ThemeDef {
        key: "dark",
        name: "Dark",
        heading_font: "sans",
        body_font: "sans",
        colors: [
            "#14151A", "#E6E7EB", "#FFFFFF", "#8B9CFF", "#F2B35E", "#9AA0AE", "#1F2129",
        ],
    },
    ThemeDef {
        key: "paper",
        name: "Paper",
        heading_font: "serif",
        body_font: "serif",
        colors: [
            "#FBF8F1", "#2B2723", "#1A1612", "#A2462E", "#3F6B5C", "#655D53", "#F1EBDD",
        ],
    },
    ThemeDef {
        key: "contrast",
        name: "Contrast",
        heading_font: "sans",
        body_font: "serif",
        colors: [
            "#FFFFFF", "#000000", "#000000", "#D7263D", "#1B998B", "#4A4A4A", "#F0F0F0",
        ],
    },
    ThemeDef {
        key: "dusk",
        name: "Dusk",
        heading_font: "sans",
        body_font: "sans",
        colors: [
            "#1B1830", "#E4E0F5", "#FFFFFF", "#B79CFF", "#F4A261", "#A9A3C4", "#262240",
        ],
    },
    ThemeDef {
        key: "ocean",
        name: "Ocean",
        heading_font: "sans",
        body_font: "sans",
        colors: [
            "#0B2540", "#D6E4F0", "#FFFFFF", "#4CC9F0", "#FFD166", "#9DB4CB", "#13355A",
        ],
    },
    ThemeDef {
        key: "forest",
        name: "Forest",
        heading_font: "serif",
        body_font: "sans",
        colors: [
            "#F3F6EF", "#1E2A20", "#14301B", "#2F6B3A", "#B5651D", "#56635A", "#E3EADC",
        ],
    },
    ThemeDef {
        key: "sunset",
        name: "Sunset",
        heading_font: "sans",
        body_font: "sans",
        colors: [
            "#FFF4EC", "#3A1F2B", "#5A1A33", "#D1495B", "#7B4FA0", "#7A5560", "#FBE3D3",
        ],
    },
    ThemeDef {
        key: "mono",
        name: "Mono",
        heading_font: "mono",
        body_font: "sans",
        colors: [
            "#FAFAFA", "#1A1A1A", "#000000", "#111111", "#777777", "#5C5C5C", "#EDEDED",
        ],
    },
    ThemeDef {
        key: "blueprint",
        name: "Blueprint",
        heading_font: "mono",
        body_font: "sans",
        colors: [
            "#123A6B", "#E8F1FB", "#FFFFFF", "#9BD1FF", "#FFE08A", "#B4CBE6", "#1B4A82",
        ],
    },
];

/// The order the theme menu lists the built-in themes in.
pub const THEME_ORDER: &[&str] = &[
    "light",
    "dark",
    "paper",
    "contrast",
    "dusk",
    "ocean",
    "forest",
    "sunset",
    "mono",
    "blueprint",
];

impl ThemeDef {
    /// This built-in theme as a [`Theme`].
    pub fn to_theme(&self) -> Theme {
        let mut fonts = BTreeMap::new();
        fonts.insert("heading".to_owned(), self.heading_font.to_owned());
        fonts.insert("body".to_owned(), self.body_font.to_owned());
        let colors = THEME_COLORS
            .iter()
            .zip(self.colors)
            .map(|(k, v)| ((*k).to_owned(), v.to_owned()))
            .collect();
        Theme {
            name: self.name.to_owned(),
            fonts,
            colors,
        }
    }
}

/// The built-in theme named `name` (case and surrounding space ignored).
pub fn theme_preset(name: &str) -> Option<&'static ThemeDef> {
    let key = name.trim().to_lowercase();
    THEMES.iter().find(|t| t.key == key)
}

/// A copy of a built-in theme; light when the name is unknown.
pub fn theme_named(name: &str) -> Theme {
    theme_preset(name)
        .or_else(|| THEMES.first())
        .map(ThemeDef::to_theme)
        .unwrap_or_default()
}

fn para(text: &str, size: f64, bold: bool, font: &str, color: &str, align: &str) -> Paragraph {
    Paragraph {
        align: align.to_owned(),
        runs: vec![Run {
            text: text.to_owned(),
            size,
            bold,
            font: font.to_owned(),
            color: color.to_owned(),
            ..Run::default()
        }],
        ..Paragraph::default()
    }
}

fn text_el(placeholder: &str, f: Frame, valign: &str, ps: Vec<Paragraph>) -> Element {
    Element {
        id: new_id("e"),
        kind: "text".to_owned(),
        placeholder: placeholder.to_owned(),
        frame: f,
        valign: valign.to_owned(),
        paragraphs: ps,
        ..Element::default()
    }
}

/// An empty image placeholder: a text element with the image role and no
/// text, so it draws nothing in presentation, PDF and PPTX. The editor shows
/// it as a "click to add image" box and swaps in an image element with the
/// same frame and role.
fn image_slot(f: Frame) -> Element {
    text_el(
        "image",
        f,
        "middle",
        vec![para("", 40.0, false, "body", "muted", "")],
    )
}

fn heading(t: &str, size: f64, f: Frame, valign: &str, align: &str) -> Element {
    text_el(
        "title",
        f,
        valign,
        vec![para(t, size, true, "heading", "heading", align)],
    )
}

fn body(p: &str, f: Frame) -> Element {
    text_el(
        p,
        f,
        "top",
        vec![Paragraph {
            bullet: "disc".to_owned(),
            runs: vec![Run {
                size: 44.0,
                font: "body".to_owned(),
                color: "text".to_owned(),
                ..Run::default()
            }],
            ..Paragraph::default()
        }],
    )
}

const fn fr(x: f64, y: f64, w: f64, h: f64) -> Frame {
    Frame::new(x, y, w, h)
}

fn muted(size: f64, align: &str) -> Vec<Paragraph> {
    vec![para("", size, false, "body", "muted", align)]
}

/// The elements a layout starts with. `title` is used for the title slide.
pub fn placeholders(layout: &str, title: &str) -> Vec<Element> {
    match layout {
        "title" => {
            let title = if title.is_empty() { "Title" } else { title };
            vec![
                heading(title, 112.0, fr(160.0, 300.0, 1600.0, 280.0), "bottom", ""),
                text_el(
                    "subtitle",
                    fr(160.0, 600.0, 1600.0, 120.0),
                    "top",
                    muted(44.0, ""),
                ),
            ]
        }
        "title-body" => vec![
            heading("", 80.0, fr(120.0, 80.0, 1680.0, 160.0), "middle", ""),
            body("body", fr(120.0, 280.0, 1680.0, 700.0)),
        ],
        "two-column" => vec![
            heading("", 80.0, fr(120.0, 80.0, 1680.0, 160.0), "middle", ""),
            body("body", fr(120.0, 280.0, 810.0, 700.0)),
            body("body2", fr(990.0, 280.0, 810.0, 700.0)),
        ],
        "image-right" => vec![
            heading("", 72.0, fr(120.0, 120.0, 800.0, 300.0), "top", ""),
            text_el(
                "body",
                fr(120.0, 460.0, 800.0, 480.0),
                "top",
                vec![para("", 40.0, false, "body", "text", "")],
            ),
            image_slot(fr(1000.0, 120.0, 800.0, 840.0)),
        ],
        "section" => vec![heading(
            "",
            128.0,
            fr(160.0, 380.0, 1600.0, 320.0),
            "middle",
            "center",
        )],
        "quote" => {
            let mut q = para("", 72.0, false, "heading", "heading", "");
            q.runs[0].italic = true;
            vec![
                text_el("body", fr(200.0, 220.0, 1520.0, 480.0), "bottom", vec![q]),
                text_el(
                    "subtitle",
                    fr(200.0, 740.0, 1520.0, 100.0),
                    "top",
                    muted(44.0, ""),
                ),
            ]
        }
        "big-number" => vec![
            heading(
                "",
                280.0,
                fr(160.0, 220.0, 1600.0, 420.0),
                "bottom",
                "center",
            ),
            text_el(
                "subtitle",
                fr(160.0, 680.0, 1600.0, 160.0),
                "top",
                muted(56.0, "center"),
            ),
        ],
        "three-column" => vec![
            heading("", 80.0, fr(120.0, 80.0, 1680.0, 160.0), "middle", ""),
            body("body", fr(120.0, 280.0, 520.0, 700.0)),
            body("body2", fr(700.0, 280.0, 520.0, 700.0)),
            body("body3", fr(1280.0, 280.0, 520.0, 700.0)),
        ],
        "comparison" => vec![
            heading("", 80.0, fr(120.0, 80.0, 1680.0, 160.0), "middle", ""),
            text_el(
                "label",
                fr(120.0, 280.0, 810.0, 90.0),
                "middle",
                vec![para("", 52.0, true, "heading", "accent", "")],
            ),
            text_el(
                "label2",
                fr(990.0, 280.0, 810.0, 90.0),
                "middle",
                vec![para("", 52.0, true, "heading", "accent", "")],
            ),
            body("body", fr(120.0, 390.0, 810.0, 590.0)),
            body("body2", fr(990.0, 390.0, 810.0, 590.0)),
        ],
        "image-full" => vec![
            image_slot(fr(0.0, 0.0, 1920.0, 1080.0)),
            text_el(
                "title",
                fr(120.0, 780.0, 1680.0, 200.0),
                "bottom",
                vec![para("", 96.0, true, "heading", "#FFFFFF", "")],
            ),
        ],
        "image-left" => vec![
            image_slot(fr(120.0, 120.0, 800.0, 840.0)),
            heading("", 72.0, fr(1000.0, 120.0, 800.0, 300.0), "top", ""),
            text_el(
                "body",
                fr(1000.0, 460.0, 800.0, 480.0),
                "top",
                vec![para("", 40.0, false, "body", "text", "")],
            ),
        ],
        "agenda" => vec![
            heading("", 80.0, fr(120.0, 80.0, 1680.0, 160.0), "middle", ""),
            text_el(
                "body",
                fr(120.0, 280.0, 1680.0, 700.0),
                "top",
                vec![Paragraph {
                    bullet: "number".to_owned(),
                    runs: vec![Run {
                        size: 52.0,
                        font: "body".to_owned(),
                        color: "text".to_owned(),
                        ..Run::default()
                    }],
                    ..Paragraph::default()
                }],
            ),
        ],
        "closing" => {
            let title = if title.is_empty() { "Thank you" } else { title };
            vec![
                heading(
                    title,
                    128.0,
                    fr(160.0, 300.0, 1600.0, 280.0),
                    "bottom",
                    "center",
                ),
                text_el(
                    "subtitle",
                    fr(160.0, 620.0, 1600.0, 140.0),
                    "top",
                    muted(44.0, "center"),
                ),
            ]
        }
        _ => Vec::new(),
    }
}

/// An empty slide with a layout's placeholders.
pub fn new_slide(layout: &str, title: &str) -> Slide {
    let layout = if LAYOUTS.contains(&layout) {
        layout
    } else {
        "title-body"
    };
    Slide {
        id: new_id("s"),
        layout: layout.to_owned(),
        elements: placeholders(layout, title),
        ..Slide::default()
    }
}

/// A deck with one title slide.
pub fn new_deck(title: &str, theme: &str) -> Deck {
    Deck {
        schema: SCHEMA,
        size: Size {
            w: WIDTH,
            h: HEIGHT,
        },
        theme: theme_named(theme),
        assets: BTreeMap::<String, Asset>::new(),
        slides: vec![new_slide("title", title)],
    }
}

/// The WCAG contrast ratio of two `#RRGGBB` colours (1 to 21).
pub fn contrast(a: &str, b: &str) -> f64 {
    let (mut la, mut lb) = (luminance(a), luminance(b));
    if la < lb {
        std::mem::swap(&mut la, &mut lb);
    }
    (la + 0.05) / (lb + 0.05)
}

fn luminance(hex: &str) -> f64 {
    let mut rgb = [0.0f64; 3];
    for (i, out) in rgb.iter_mut().enumerate() {
        let v = hex
            .get(1 + 2 * i..3 + 2 * i)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .unwrap_or(0);
        let c = f64::from(v) / 255.0;
        *out = if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// A theme a person saved, from its stored name, fonts and colours (JSON
/// objects).
pub fn saved_theme(name: &str, fonts: &[u8], colors: &[u8]) -> Result<Theme, AppError> {
    let fonts: BTreeMap<String, String> =
        serde_json::from_slice(fonts).map_err(|e| invalid(format!("saved theme fonts: {e}")))?;
    let colors: BTreeMap<String, String> =
        serde_json::from_slice(colors).map_err(|e| invalid(format!("saved theme colors: {e}")))?;
    let mut t = Theme {
        name: name.to_owned(),
        fonts,
        colors,
    };
    t.validate()?;
    Ok(t)
}
