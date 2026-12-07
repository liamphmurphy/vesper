//! Slide deck schema, built-in themes, color/paint/font resolution, layout placeholders,
//! relayout, slide title extraction, and WCAG contrast checks.
//!
//! Parity with `server/internal/deck` and `macos/Sources/VesperCore/Native/Slides/SlideSchemaAndGeometry.swift`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const SLIDE_WIDTH: f64 = 1920.0;
pub const SLIDE_HEIGHT: f64 = 1080.0;
pub const SLIDE_INSET: f64 = 16.0;
pub const LINE_HEIGHT_MULTIPLIER: f64 = 1.2;
pub const BULLET_INDENT: f64 = 60.0;
pub const STRIKE_POSITION: f64 = 0.26;

/// Error returned across the Slides UniFFI boundary.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum SlError {
    InvalidJson { message: String },
}

impl std::fmt::Display for SlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlError::InvalidJson { message } => write!(f, "invalid slides JSON: {message}"),
        }
    }
}

impl std::error::Error for SlError {}

/// Font slot for slide themes and runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum SlFontSlot {
    Sans,
    Serif,
    Mono,
}

impl SlFontSlot {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "sans" => Some(Self::Sans),
            "serif" => Some(Self::Serif),
            "mono" => Some(Self::Mono),
            _ => None,
        }
    }

    pub fn metrics(self) -> (f64, f64) {
        match self {
            Self::Sans => (0.9053, 0.2119),
            Self::Serif => (0.8911, 0.2163),
            Self::Mono => (0.8325, 0.3003),
        }
    }

    pub fn office_font_name(self) -> &'static str {
        match self {
            Self::Sans => "Arial",
            Self::Serif => "Georgia",
            Self::Mono => "Courier New",
        }
    }
}

/// Named color slot in a slide theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum SlThemeColorKey {
    Background,
    Text,
    Heading,
    Accent,
    Accent2,
    Muted,
    Surface,
}

impl SlThemeColorKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Text => "text",
            Self::Heading => "heading",
            Self::Accent => "accent",
            Self::Accent2 => "accent2",
            Self::Muted => "muted",
            Self::Surface => "surface",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "background" => Some(Self::Background),
            "text" => Some(Self::Text),
            "heading" => Some(Self::Heading),
            "accent" => Some(Self::Accent),
            "accent2" => Some(Self::Accent2),
            "muted" => Some(Self::Muted),
            "surface" => Some(Self::Surface),
            _ => None,
        }
    }
}

/// Linear gradient specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct SlGradient {
    #[serde(rename = "type")]
    pub kind: String,
    pub angle: f64,
    pub stops: Vec<String>,
}

/// Fill value: either a solid color reference/hex or a linear gradient.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(untagged)]
pub enum SlFill {
    Solid { color: String },
    Gradient { gradient: SlGradient },
}

// Custom serde for `SlFill` so JSON matches Swift (`"accent"` or `{"type":"linear",...}`).
// Note: UniFFI enums with named fields serialize as tagged by default in serde if derived,
// so we use an internal serde model `SlideFill` for exact JSON wire format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SlideFill {
    Solid(String),
    Gradient(SlGradient),
}

impl From<SlFill> for SlideFill {
    fn from(value: SlFill) -> Self {
        match value {
            SlFill::Solid { color } => SlideFill::Solid(color),
            SlFill::Gradient { gradient } => SlideFill::Gradient(gradient),
        }
    }
}

/// Resolved concrete paint (hex colors resolved against a theme).
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum SlResolvedPaint {
    Solid {
        color: String,
    },
    Gradient {
        angle: f64,
        start: String,
        end: String,
    },
}

/// Stroke dash style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum SlDash {
    Solid,
    Dash,
    Dot,
    DashDot,
    LongDash,
}

impl SlDash {
    pub fn pattern_multipliers(self) -> &'static [f64] {
        match self {
            Self::Solid => &[],
            Self::Dash => &[4.0, 3.0],
            Self::Dot => &[1.0, 1.0],
            Self::DashDot => &[4.0, 3.0, 1.0, 3.0],
            Self::LongDash => &[8.0, 3.0],
        }
    }

    pub fn pptx_value(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Dash => "dash",
            Self::Dot => "sysDot",
            Self::DashDot => "dashDot",
            Self::LongDash => "lgDash",
        }
    }

    pub fn lengths(self, stroke_width: f64) -> Vec<f64> {
        self.pattern_multipliers()
            .iter()
            .map(|m| m * stroke_width)
            .collect()
    }
}

/// 2D rectangle frame in slide coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct SlFrame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Image crop fractions (0..1 per edge).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize, uniffi::Record)]
pub struct SlCrop {
    pub l: f64,
    pub t: f64,
    pub r: f64,
    pub b: f64,
}

/// All 21 preset slide shape kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum SlShapeKind {
    Rect,
    RoundRect,
    Ellipse,
    Triangle,
    RtTriangle,
    Diamond,
    Pentagon,
    Hexagon,
    Octagon,
    RightArrow,
    LeftArrow,
    UpArrow,
    DownArrow,
    Chevron,
    HomePlate,
    WedgeRectCallout,
    WedgeRoundRectCallout,
    Star5,
    Plus,
    Donut,
    Heart,
}

impl SlShapeKind {
    pub const ALL: [SlShapeKind; 21] = [
        Self::Rect,
        Self::RoundRect,
        Self::Ellipse,
        Self::Triangle,
        Self::RtTriangle,
        Self::Diamond,
        Self::Pentagon,
        Self::Hexagon,
        Self::Octagon,
        Self::RightArrow,
        Self::LeftArrow,
        Self::UpArrow,
        Self::DownArrow,
        Self::Chevron,
        Self::HomePlate,
        Self::WedgeRectCallout,
        Self::WedgeRoundRectCallout,
        Self::Star5,
        Self::Plus,
        Self::Donut,
        Self::Heart,
    ];

    pub fn is_preset(self) -> bool {
        !matches!(self, Self::Rect | Self::RoundRect | Self::Ellipse)
    }

    pub fn pptx_raw_value(self) -> &'static str {
        match self {
            Self::Rect => "rect",
            Self::RoundRect => "roundRect",
            Self::Ellipse => "ellipse",
            Self::Triangle => "triangle",
            Self::RtTriangle => "rtTriangle",
            Self::Diamond => "diamond",
            Self::Pentagon => "pentagon",
            Self::Hexagon => "hexagon",
            Self::Octagon => "octagon",
            Self::RightArrow => "rightArrow",
            Self::LeftArrow => "leftArrow",
            Self::UpArrow => "upArrow",
            Self::DownArrow => "downArrow",
            Self::Chevron => "chevron",
            Self::HomePlate => "homePlate",
            Self::WedgeRectCallout => "wedgeRectCallout",
            Self::WedgeRoundRectCallout => "wedgeRoundRectCallout",
            Self::Star5 => "star5",
            Self::Plus => "plus",
            Self::Donut => "donut",
            Self::Heart => "heart",
        }
    }
}

/// Slide layout kind (14 built-in layouts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "kebab-case")]
pub enum SlLayoutKind {
    Title,
    TitleBody,
    TwoColumn,
    ImageRight,
    Section,
    Blank,
    Quote,
    BigNumber,
    ThreeColumn,
    Comparison,
    ImageFull,
    ImageLeft,
    Agenda,
    Closing,
}

impl SlLayoutKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::TitleBody => "Title and body",
            Self::TwoColumn => "Two columns",
            Self::ImageRight => "Text and image",
            Self::Section => "Section",
            Self::Blank => "Blank",
            Self::Quote => "Quote",
            Self::BigNumber => "Big number",
            Self::ThreeColumn => "Three columns",
            Self::Comparison => "Comparison",
            Self::ImageFull => "Full-bleed image",
            Self::ImageLeft => "Image and text",
            Self::Agenda => "Agenda",
            Self::Closing => "Closing",
        }
    }
}

/// Theme font pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct SlThemeFonts {
    pub heading: SlFontSlot,
    pub body: SlFontSlot,
}

/// Theme color palette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct SlThemeColors {
    pub background: String,
    pub text: String,
    pub heading: String,
    pub accent: String,
    pub accent2: String,
    pub muted: String,
    pub surface: String,
}

impl SlThemeColors {
    pub fn get(&self, key: SlThemeColorKey) -> &str {
        match key {
            SlThemeColorKey::Background => &self.background,
            SlThemeColorKey::Text => &self.text,
            SlThemeColorKey::Heading => &self.heading,
            SlThemeColorKey::Accent => &self.accent,
            SlThemeColorKey::Accent2 => &self.accent2,
            SlThemeColorKey::Muted => &self.muted,
            SlThemeColorKey::Surface => &self.surface,
        }
    }
}

/// Complete slide theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct SlTheme {
    pub name: String,
    pub fonts: SlThemeFonts,
    pub colors: SlThemeColors,
}

/// Linear gradient endpoints in slide coordinates.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SlGradientLine {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

/// Parsed RGBA color components in 0..1.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SlRgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

/// A WCAG contrast failure between a foreground and background theme color.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SlContrastIssue {
    pub fg: SlThemeColorKey,
    pub bg: SlThemeColorKey,
    pub ratio: f64,
}

// MARK: - Internal serde deck model (exact JSON wire format)

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideRun {
    pub text: String,
    pub size: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
}

impl SlideRun {
    pub fn plain(text: impl Into<String>, size: f64) -> Self {
        Self {
            text: text.into(),
            size,
            bold: None,
            italic: None,
            underline: None,
            strike: None,
            color: None,
            highlight: None,
            font: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideParagraph {
    pub runs: Vec<SlideRun>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bullet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_before: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_spacing: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideTextBox {
    pub paragraphs: Vec<SlideParagraph>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valign: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideTextElement {
    pub id: String,
    pub frame: SlFrame,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub paragraphs: Vec<SlideParagraph>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valign: Option<String>,
}

impl SlideTextElement {
    pub fn text_box(&self) -> SlideTextBox {
        SlideTextBox {
            paragraphs: self.paragraphs.clone(),
            valign: self.valign.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideShapeElement {
    pub id: String,
    pub frame: SlFrame,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub shape: SlShapeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<SlideFill>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_opacity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_opacity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dash: Option<SlDash>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<SlideTextBox>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideLineElement {
    pub id: String,
    pub frame: SlFrame,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub stroke: String,
    pub stroke_width: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_opacity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dash: Option<SlDash>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_arrow: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_arrow: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideImageElement {
    pub id: String,
    pub frame: SlFrame,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub asset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<SlCrop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideGroupElement {
    pub id: String,
    pub frame: SlFrame,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub elements: Vec<SlideElement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SlideElement {
    Text(SlideTextElement),
    Shape(SlideShapeElement),
    Line(SlideLineElement),
    Image(SlideImageElement),
    Group(SlideGroupElement),
}

impl SlideElement {
    pub fn id(&self) -> &str {
        match self {
            Self::Text(e) => &e.id,
            Self::Shape(e) => &e.id,
            Self::Line(e) => &e.id,
            Self::Image(e) => &e.id,
            Self::Group(e) => &e.id,
        }
    }

    pub fn set_id(&mut self, id: String) {
        match self {
            Self::Text(e) => e.id = id,
            Self::Shape(e) => e.id = id,
            Self::Line(e) => e.id = id,
            Self::Image(e) => e.id = id,
            Self::Group(e) => e.id = id,
        }
    }

    pub fn frame(&self) -> SlFrame {
        match self {
            Self::Text(e) => e.frame,
            Self::Shape(e) => e.frame,
            Self::Line(e) => e.frame,
            Self::Image(e) => e.frame,
            Self::Group(e) => e.frame,
        }
    }

    pub fn set_frame(&mut self, frame: SlFrame) {
        match self {
            Self::Text(e) => e.frame = frame,
            Self::Shape(e) => e.frame = frame,
            Self::Line(e) => e.frame = frame,
            Self::Image(e) => e.frame = frame,
            Self::Group(e) => e.frame = frame,
        }
    }

    pub fn rotation(&self) -> Option<f64> {
        match self {
            Self::Text(e) => e.rotation,
            Self::Shape(e) => e.rotation,
            Self::Line(e) => e.rotation,
            Self::Image(e) => e.rotation,
            Self::Group(e) => e.rotation,
        }
    }

    pub fn placeholder(&self) -> Option<&str> {
        match self {
            Self::Text(e) => e.placeholder.as_deref(),
            Self::Shape(e) => e.placeholder.as_deref(),
            Self::Line(e) => e.placeholder.as_deref(),
            Self::Image(e) => e.placeholder.as_deref(),
            Self::Group(e) => e.placeholder.as_deref(),
        }
    }

    pub fn set_placeholder(&mut self, placeholder: Option<String>) {
        match self {
            Self::Text(e) => e.placeholder = placeholder,
            Self::Shape(e) => e.placeholder = placeholder,
            Self::Line(e) => e.placeholder = placeholder,
            Self::Image(e) => e.placeholder = placeholder,
            Self::Group(e) => e.placeholder = placeholder,
        }
    }

    pub fn text_box(&self) -> Option<SlideTextBox> {
        match self {
            Self::Text(e) => Some(e.text_box()),
            Self::Shape(e) => e.text.clone(),
            _ => None,
        }
    }

    pub fn is_image_slot(&self) -> bool {
        matches!(self, Self::Text(e) if e.placeholder.as_deref() == Some("image"))
    }

    pub fn plain_text(&self) -> String {
        match self {
            Self::Image(img) => img.alt.clone().unwrap_or_default(),
            _ => self
                .text_box()
                .map(|tb| {
                    tb.paragraphs
                        .iter()
                        .map(|p| {
                            p.runs
                                .iter()
                                .map(|r| r.text.as_str())
                                .collect::<Vec<_>>()
                                .join("")
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlideBackground {
    pub color: SlideFill,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slide {
    pub id: String,
    pub layout: SlLayoutKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<SlideBackground>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    pub elements: Vec<SlideElement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlideAsset {
    pub mime: String,
    pub w: i64,
    pub h: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SlideDeckSize {
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlideDeck {
    pub schema: i64,
    pub size: SlideDeckSize,
    pub theme: SlTheme,
    pub assets: BTreeMap<String, SlideAsset>,
    pub slides: Vec<Slide>,
}

// MARK: - Built-in Themes, ID Generation & Schema Helpers

pub const THEME_ORDER: [&str; 10] = [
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

pub fn built_in_themes() -> HashMap<String, SlTheme> {
    let mut m = HashMap::with_capacity(10);
    m.insert(
        "light".into(),
        SlTheme {
            name: "Light".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Sans,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#FFFFFF".into(),
                text: "#1F2328".into(),
                heading: "#111418".into(),
                accent: "#3B6FE0".into(),
                accent2: "#E8A33D".into(),
                muted: "#5F6673".into(),
                surface: "#F3F5F9".into(),
            },
        },
    );
    m.insert(
        "dark".into(),
        SlTheme {
            name: "Dark".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Sans,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#14151A".into(),
                text: "#E6E7EB".into(),
                heading: "#FFFFFF".into(),
                accent: "#8B9CFF".into(),
                accent2: "#F2B35E".into(),
                muted: "#9AA0AE".into(),
                surface: "#1F2129".into(),
            },
        },
    );
    m.insert(
        "paper".into(),
        SlTheme {
            name: "Paper".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Serif,
                body: SlFontSlot::Serif,
            },
            colors: SlThemeColors {
                background: "#FBF8F1".into(),
                text: "#2B2723".into(),
                heading: "#1A1612".into(),
                accent: "#A2462E".into(),
                accent2: "#3F6B5C".into(),
                muted: "#655D53".into(),
                surface: "#F1EBDD".into(),
            },
        },
    );
    m.insert(
        "contrast".into(),
        SlTheme {
            name: "Contrast".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Sans,
                body: SlFontSlot::Serif,
            },
            colors: SlThemeColors {
                background: "#FFFFFF".into(),
                text: "#000000".into(),
                heading: "#000000".into(),
                accent: "#D7263D".into(),
                accent2: "#1B998B".into(),
                muted: "#4A4A4A".into(),
                surface: "#F0F0F0".into(),
            },
        },
    );
    m.insert(
        "dusk".into(),
        SlTheme {
            name: "Dusk".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Sans,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#1B1830".into(),
                text: "#E4E0F5".into(),
                heading: "#FFFFFF".into(),
                accent: "#B79CFF".into(),
                accent2: "#F4A261".into(),
                muted: "#A9A3C4".into(),
                surface: "#262240".into(),
            },
        },
    );
    m.insert(
        "ocean".into(),
        SlTheme {
            name: "Ocean".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Sans,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#0B2540".into(),
                text: "#D6E4F0".into(),
                heading: "#FFFFFF".into(),
                accent: "#4CC9F0".into(),
                accent2: "#FFD166".into(),
                muted: "#9DB4CB".into(),
                surface: "#13355A".into(),
            },
        },
    );
    m.insert(
        "forest".into(),
        SlTheme {
            name: "Forest".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Serif,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#F3F6EF".into(),
                text: "#1E2A20".into(),
                heading: "#14301B".into(),
                accent: "#2F6B3A".into(),
                accent2: "#B5651D".into(),
                muted: "#56635A".into(),
                surface: "#E3EADC".into(),
            },
        },
    );
    m.insert(
        "sunset".into(),
        SlTheme {
            name: "Sunset".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Sans,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#FFF4EC".into(),
                text: "#3A1F2B".into(),
                heading: "#5A1A33".into(),
                accent: "#D1495B".into(),
                accent2: "#7B4FA0".into(),
                muted: "#7A5560".into(),
                surface: "#FBE3D3".into(),
            },
        },
    );
    m.insert(
        "mono".into(),
        SlTheme {
            name: "Mono".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Mono,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#FAFAFA".into(),
                text: "#1A1A1A".into(),
                heading: "#000000".into(),
                accent: "#111111".into(),
                accent2: "#777777".into(),
                muted: "#5C5C5C".into(),
                surface: "#EDEDED".into(),
            },
        },
    );
    m.insert(
        "blueprint".into(),
        SlTheme {
            name: "Blueprint".into(),
            fonts: SlThemeFonts {
                heading: SlFontSlot::Mono,
                body: SlFontSlot::Sans,
            },
            colors: SlThemeColors {
                background: "#123A6B".into(),
                text: "#E8F1FB".into(),
                heading: "#FFFFFF".into(),
                accent: "#9BD1FF".into(),
                accent2: "#FFE08A".into(),
                muted: "#B4CBE6".into(),
                surface: "#1B4A82".into(),
            },
        },
    );
    m
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn new_id(prefix: &str) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    seq.hash(&mut hasher);
    if let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) {
        dur.as_nanos().hash(&mut hasher);
    }
    let mut state = hasher.finish();
    let mut out = String::with_capacity(prefix.len() + 1 + 10);
    out.push_str(prefix);
    out.push('_');
    for _ in 0..10 {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        out.push(ALPHABET[(z & 31) as usize] as char);
    }
    out
}

pub fn parse_deck(json: &str) -> Result<SlideDeck, SlError> {
    serde_json::from_str(json).map_err(|e| SlError::InvalidJson {
        message: e.to_string(),
    })
}

pub fn encode_deck(deck: &SlideDeck) -> Result<String, SlError> {
    serde_json::to_string(deck).map_err(|e| SlError::InvalidJson {
        message: e.to_string(),
    })
}

pub fn resolve_color(
    theme: &SlTheme,
    color_ref: Option<&str>,
    fallback: SlThemeColorKey,
) -> String {
    let v = color_ref.unwrap_or_else(|| fallback.as_str());
    if v.starts_with('#') {
        return v.to_uppercase();
    }
    if let Some(key) = SlThemeColorKey::from_name(v) {
        return theme.colors.get(key).to_uppercase();
    }
    theme.colors.get(fallback).to_uppercase()
}

pub fn resolve_paint(
    theme: &SlTheme,
    fill: Option<&SlideFill>,
    fallback: SlThemeColorKey,
) -> SlResolvedPaint {
    let Some(fill) = fill else {
        return SlResolvedPaint::Solid {
            color: resolve_color(theme, None, fallback),
        };
    };
    match fill {
        SlideFill::Solid(s) => SlResolvedPaint::Solid {
            color: resolve_color(theme, Some(s.as_str()), fallback),
        },
        SlideFill::Gradient(g) => {
            let first = g.stops.first().map(String::as_str);
            let second = g.stops.get(1).map(String::as_str).or(first);
            let s0 = resolve_color(theme, first, fallback);
            let s1 = resolve_color(theme, second, fallback);
            SlResolvedPaint::Gradient {
                angle: g.angle,
                start: s0,
                end: s1,
            }
        }
    }
}

pub fn slot_of(theme: &SlTheme, font: Option<&str>) -> SlFontSlot {
    match font {
        None => theme.fonts.body,
        Some("heading") => theme.fonts.heading,
        Some("body") => theme.fonts.body,
        Some(other) => SlFontSlot::from_name(other).unwrap_or(theme.fonts.body),
    }
}

pub fn gradient_line(angle: f64, x: f64, y: f64, w: f64, h: f64) -> SlGradientLine {
    let rad = angle * std::f64::consts::PI / 180.0;
    let dx = rad.cos();
    let dy = rad.sin();
    let half = ((w * dx).abs() + (h * dy).abs()) / 2.0;
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    SlGradientLine {
        x1: cx - dx * half,
        y1: cy - dy * half,
        x2: cx + dx * half,
        y2: cy + dy * half,
    }
}

pub fn placeholders(layout: SlLayoutKind, title: &str) -> Vec<SlideElement> {
    let heading = |text: &str, size: f64, frame: SlFrame, valign: &str, align: Option<&str>| {
        SlideElement::Text(SlideTextElement {
            id: new_id("e"),
            frame,
            rotation: None,
            placeholder: Some("title".into()),
            paragraphs: vec![SlideParagraph {
                runs: vec![SlideRun {
                    text: text.into(),
                    size,
                    bold: Some(true),
                    italic: None,
                    underline: None,
                    strike: None,
                    color: Some("heading".into()),
                    highlight: None,
                    font: Some("heading".into()),
                }],
                align: align.map(Into::into),
                bullet: None,
                level: None,
                space_before: None,
                line_spacing: None,
            }],
            valign: Some(valign.into()),
        })
    };

    let body = |role: &str, frame: SlFrame| {
        SlideElement::Text(SlideTextElement {
            id: new_id("e"),
            frame,
            rotation: None,
            placeholder: Some(role.into()),
            paragraphs: vec![SlideParagraph {
                runs: vec![SlideRun {
                    text: String::new(),
                    size: 44.0,
                    bold: None,
                    italic: None,
                    underline: None,
                    strike: None,
                    color: Some("text".into()),
                    highlight: None,
                    font: Some("body".into()),
                }],
                align: None,
                bullet: Some("disc".into()),
                level: None,
                space_before: None,
                line_spacing: None,
            }],
            valign: Some("top".into()),
        })
    };

    let image_slot = |frame: SlFrame| {
        SlideElement::Text(SlideTextElement {
            id: new_id("e"),
            frame,
            rotation: None,
            placeholder: Some("image".into()),
            paragraphs: vec![SlideParagraph {
                runs: vec![SlideRun {
                    text: String::new(),
                    size: 40.0,
                    bold: None,
                    italic: None,
                    underline: None,
                    strike: None,
                    color: Some("muted".into()),
                    highlight: None,
                    font: Some("body".into()),
                }],
                align: None,
                bullet: None,
                level: None,
                space_before: None,
                line_spacing: None,
            }],
            valign: Some("middle".into()),
        })
    };

    let text_el = |frame: SlFrame,
                   placeholder: &str,
                   run: SlideRun,
                   align: Option<&str>,
                   bullet: Option<&str>,
                   valign: &str| {
        SlideElement::Text(SlideTextElement {
            id: new_id("e"),
            frame,
            rotation: None,
            placeholder: Some(placeholder.into()),
            paragraphs: vec![SlideParagraph {
                runs: vec![run],
                align: align.map(Into::into),
                bullet: bullet.map(Into::into),
                level: None,
                space_before: None,
                line_spacing: None,
            }],
            valign: Some(valign.into()),
        })
    };

    let run = |size: f64,
               bold: Option<bool>,
               italic: Option<bool>,
               color: &str,
               font: &str|
     -> SlideRun {
        SlideRun {
            text: String::new(),
            size,
            bold,
            italic,
            underline: None,
            strike: None,
            color: Some(color.into()),
            highlight: None,
            font: Some(font.into()),
        }
    };

    match layout {
        SlLayoutKind::Title => vec![
            heading(
                if title.is_empty() { "Title" } else { title },
                112.0,
                SlFrame {
                    x: 160.0,
                    y: 300.0,
                    w: 1600.0,
                    h: 280.0,
                },
                "bottom",
                None,
            ),
            text_el(
                SlFrame {
                    x: 160.0,
                    y: 600.0,
                    w: 1600.0,
                    h: 120.0,
                },
                "subtitle",
                run(44.0, None, None, "muted", "body"),
                None,
                None,
                "top",
            ),
        ],
        SlLayoutKind::TitleBody => vec![
            heading(
                "",
                80.0,
                SlFrame {
                    x: 120.0,
                    y: 80.0,
                    w: 1680.0,
                    h: 160.0,
                },
                "middle",
                None,
            ),
            body(
                "body",
                SlFrame {
                    x: 120.0,
                    y: 280.0,
                    w: 1680.0,
                    h: 700.0,
                },
            ),
        ],
        SlLayoutKind::TwoColumn => vec![
            heading(
                "",
                80.0,
                SlFrame {
                    x: 120.0,
                    y: 80.0,
                    w: 1680.0,
                    h: 160.0,
                },
                "middle",
                None,
            ),
            body(
                "body",
                SlFrame {
                    x: 120.0,
                    y: 280.0,
                    w: 810.0,
                    h: 700.0,
                },
            ),
            body(
                "body2",
                SlFrame {
                    x: 990.0,
                    y: 280.0,
                    w: 810.0,
                    h: 700.0,
                },
            ),
        ],
        SlLayoutKind::ImageRight => vec![
            heading(
                "",
                72.0,
                SlFrame {
                    x: 120.0,
                    y: 120.0,
                    w: 800.0,
                    h: 300.0,
                },
                "top",
                None,
            ),
            text_el(
                SlFrame {
                    x: 120.0,
                    y: 460.0,
                    w: 800.0,
                    h: 480.0,
                },
                "body",
                run(40.0, None, None, "text", "body"),
                None,
                None,
                "top",
            ),
            image_slot(SlFrame {
                x: 1000.0,
                y: 120.0,
                w: 800.0,
                h: 840.0,
            }),
        ],
        SlLayoutKind::Section => vec![heading(
            "",
            128.0,
            SlFrame {
                x: 160.0,
                y: 380.0,
                w: 1600.0,
                h: 320.0,
            },
            "middle",
            Some("center"),
        )],
        SlLayoutKind::Quote => vec![
            text_el(
                SlFrame {
                    x: 200.0,
                    y: 220.0,
                    w: 1520.0,
                    h: 480.0,
                },
                "body",
                run(72.0, None, Some(true), "heading", "heading"),
                None,
                None,
                "bottom",
            ),
            text_el(
                SlFrame {
                    x: 200.0,
                    y: 740.0,
                    w: 1520.0,
                    h: 100.0,
                },
                "subtitle",
                run(44.0, None, None, "muted", "body"),
                None,
                None,
                "top",
            ),
        ],
        SlLayoutKind::BigNumber => vec![
            heading(
                "",
                280.0,
                SlFrame {
                    x: 160.0,
                    y: 220.0,
                    w: 1600.0,
                    h: 420.0,
                },
                "bottom",
                Some("center"),
            ),
            text_el(
                SlFrame {
                    x: 160.0,
                    y: 680.0,
                    w: 1600.0,
                    h: 160.0,
                },
                "subtitle",
                run(56.0, None, None, "muted", "body"),
                Some("center"),
                None,
                "top",
            ),
        ],
        SlLayoutKind::ThreeColumn => vec![
            heading(
                "",
                80.0,
                SlFrame {
                    x: 120.0,
                    y: 80.0,
                    w: 1680.0,
                    h: 160.0,
                },
                "middle",
                None,
            ),
            body(
                "body",
                SlFrame {
                    x: 120.0,
                    y: 280.0,
                    w: 520.0,
                    h: 700.0,
                },
            ),
            body(
                "body2",
                SlFrame {
                    x: 700.0,
                    y: 280.0,
                    w: 520.0,
                    h: 700.0,
                },
            ),
            body(
                "body3",
                SlFrame {
                    x: 1280.0,
                    y: 280.0,
                    w: 520.0,
                    h: 700.0,
                },
            ),
        ],
        SlLayoutKind::Comparison => {
            let lbl = |role: &str, x: f64| {
                text_el(
                    SlFrame {
                        x,
                        y: 280.0,
                        w: 810.0,
                        h: 90.0,
                    },
                    role,
                    run(52.0, Some(true), None, "accent", "heading"),
                    None,
                    None,
                    "middle",
                )
            };
            vec![
                heading(
                    "",
                    80.0,
                    SlFrame {
                        x: 120.0,
                        y: 80.0,
                        w: 1680.0,
                        h: 160.0,
                    },
                    "middle",
                    None,
                ),
                lbl("label", 120.0),
                lbl("label2", 990.0),
                body(
                    "body",
                    SlFrame {
                        x: 120.0,
                        y: 390.0,
                        w: 810.0,
                        h: 590.0,
                    },
                ),
                body(
                    "body2",
                    SlFrame {
                        x: 990.0,
                        y: 390.0,
                        w: 810.0,
                        h: 590.0,
                    },
                ),
            ]
        }
        SlLayoutKind::ImageFull => vec![
            image_slot(SlFrame {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            }),
            text_el(
                SlFrame {
                    x: 120.0,
                    y: 780.0,
                    w: 1680.0,
                    h: 200.0,
                },
                "title",
                run(96.0, Some(true), None, "#FFFFFF", "heading"),
                None,
                None,
                "bottom",
            ),
        ],
        SlLayoutKind::ImageLeft => vec![
            image_slot(SlFrame {
                x: 120.0,
                y: 120.0,
                w: 800.0,
                h: 840.0,
            }),
            heading(
                "",
                72.0,
                SlFrame {
                    x: 1000.0,
                    y: 120.0,
                    w: 800.0,
                    h: 300.0,
                },
                "top",
                None,
            ),
            text_el(
                SlFrame {
                    x: 1000.0,
                    y: 460.0,
                    w: 800.0,
                    h: 480.0,
                },
                "body",
                run(40.0, None, None, "text", "body"),
                None,
                None,
                "top",
            ),
        ],
        SlLayoutKind::Agenda => vec![
            heading(
                "",
                80.0,
                SlFrame {
                    x: 120.0,
                    y: 80.0,
                    w: 1680.0,
                    h: 160.0,
                },
                "middle",
                None,
            ),
            text_el(
                SlFrame {
                    x: 120.0,
                    y: 280.0,
                    w: 1680.0,
                    h: 700.0,
                },
                "body",
                run(52.0, None, None, "text", "body"),
                None,
                Some("number"),
                "top",
            ),
        ],
        SlLayoutKind::Closing => vec![
            heading(
                if title.is_empty() { "Thank you" } else { title },
                128.0,
                SlFrame {
                    x: 160.0,
                    y: 300.0,
                    w: 1600.0,
                    h: 280.0,
                },
                "bottom",
                Some("center"),
            ),
            text_el(
                SlFrame {
                    x: 160.0,
                    y: 620.0,
                    w: 1600.0,
                    h: 140.0,
                },
                "subtitle",
                run(44.0, None, None, "muted", "body"),
                Some("center"),
                None,
                "top",
            ),
        ],
        SlLayoutKind::Blank => Vec::new(),
    }
}

pub fn new_slide(layout: SlLayoutKind) -> Slide {
    Slide {
        id: new_id("s"),
        layout,
        background: None,
        notes: None,
        hidden: None,
        elements: placeholders(layout, ""),
    }
}

pub fn relayout(slide: &Slide, layout: SlLayoutKind) -> Slide {
    let fresh = placeholders(layout, "");
    let mut used = HashSet::<String>::new();
    let wants_image = fresh.iter().any(|e| e.placeholder() == Some("image"));
    let keep: Vec<&SlideElement> = if wants_image {
        slide.elements.iter().collect()
    } else {
        slide
            .elements
            .iter()
            .filter(|e| !e.is_image_slot())
            .collect()
    };

    let mut elements: Vec<SlideElement> = keep
        .into_iter()
        .map(|el| {
            if let Some(role) = el.placeholder()
                && !used.contains(role)
                && let Some(target) = fresh.iter().find(|f| f.placeholder() == Some(role))
            {
                used.insert(role.to_string());
                let mut moved = el.clone();
                moved.set_frame(target.frame());
                return moved;
            }
            el.clone()
        })
        .collect();

    for f in fresh {
        if let Some(role) = f.placeholder().map(str::to_string)
            && !used.contains(&role)
        {
            elements.push(f);
            used.insert(role);
        }
    }

    let mut out = slide.clone();
    out.layout = layout;
    out.elements = elements;
    out
}

pub fn slide_title(slide: &Slide) -> String {
    let mut all = Vec::new();
    for el in &slide.elements {
        if let SlideElement::Group(g) = el {
            all.extend(g.elements.iter());
        } else {
            all.push(el);
        }
    }
    let target = all
        .iter()
        .copied()
        .find(|e| e.placeholder() == Some("title"))
        .or_else(|| all.iter().copied().find(|e| e.text_box().is_some()));
    let raw = target
        .map(|e| e.plain_text().replace('\n', " ").trim().to_string())
        .unwrap_or_default();
    if raw.is_empty() {
        "Untitled slide".into()
    } else {
        raw
    }
}

pub fn parse_hex_rgba(hex: &str) -> SlRgba {
    let s = hex.trim_matches('#');
    if (s.len() != 6 && s.len() != 8) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return SlRgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };
    }
    let Ok(val) = u64::from_str_radix(s, 16) else {
        return SlRgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };
    };
    if s.len() == 8 {
        SlRgba {
            r: ((val >> 24) & 0xFF) as f64 / 255.0,
            g: ((val >> 16) & 0xFF) as f64 / 255.0,
            b: ((val >> 8) & 0xFF) as f64 / 255.0,
            a: (val & 0xFF) as f64 / 255.0,
        }
    } else {
        SlRgba {
            r: ((val >> 16) & 0xFF) as f64 / 255.0,
            g: ((val >> 8) & 0xFF) as f64 / 255.0,
            b: (val & 0xFF) as f64 / 255.0,
            a: 1.0,
        }
    }
}

fn luminance(hex: &str) -> f64 {
    let rgba = parse_hex_rgba(hex);
    let lin = |c: f64| {
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgba.r) + 0.7152 * lin(rgba.g) + 0.0722 * lin(rgba.b)
}

pub fn contrast_ratio(a: &str, b: &str) -> f64 {
    let la = luminance(a);
    let lb = luminance(b);
    let hi = la.max(lb);
    let lo = la.min(lb);
    (hi + 0.05) / (lo + 0.05)
}

pub fn contrast_issues(theme: &SlTheme) -> Vec<SlContrastIssue> {
    let mut out = Vec::new();
    for fg in [
        SlThemeColorKey::Text,
        SlThemeColorKey::Heading,
        SlThemeColorKey::Muted,
    ] {
        for bg in [SlThemeColorKey::Background, SlThemeColorKey::Surface] {
            let r = contrast_ratio(theme.colors.get(fg), theme.colors.get(bg));
            if r < 4.5 {
                out.push(SlContrastIssue { fg, bg, ratio: r });
            }
        }
    }
    out
}
