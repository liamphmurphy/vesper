//! A `ui` reply lowered to a flat list of drawable parts, for shells that don't
//! interpret the composition grammar themselves (the iPhone companion).
//!
//! Every decision about what shows is made here: numeric state and `When`,
//! expressions, unlinked controls, picture frames and which URL a picture may
//! load, resources bound by the server (forecasts, album art) and the visual
//! fences a Chart, Timeline, Diagram, Map or Itinerary becomes. The shell lays
//! the parts out, loads pictures through the server's link previews, and calls
//! [`rb_ui_lower`] again with the new values when a control changes.
//!
//! The rules mirror the desktop renderer (`vesper-gpui` `shell/rich/composed`).

use super::{
    Document, Node, Range, Resource, Values, eval, initial, option_value, parse, projection, shows,
    unlinked_controls, visual_source,
};
use crate::RbError;
use crate::interactive::cards::rb_format_number;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiTone {
    Neutral,
    Accent,
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiSurface {
    Plain,
    Raised,
    Sunken,
    Outline,
}

/// Cross-axis placement of a container's children; `Fill` stretches them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiAlign {
    Fill,
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiJustify {
    Start,
    Center,
    End,
    Between,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiTextSize {
    Title,
    Headline,
    Body,
    Small,
    Caption,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiTextWeight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiCalloutIcon {
    Info,
    Tip,
    Warning,
    Success,
    Umbrella,
}

/// What a picture shows. Each kind has one frame and one fit everywhere, so
/// side-by-side pictures always line up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiFrameKind {
    Photo,
    Person,
    Group,
    Place,
    Poster,
    Book,
    Album,
    Product,
    Artwork,
    Food,
    Video,
    Logo,
    /// A square crop of a person for round portraits; only People picks it.
    Face,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiFit {
    /// Cropped to fill the frame.
    Fill,
    /// Whole, on a darkened copy of itself.
    Backdrop,
    /// Whole, padded on a light tile.
    Tile,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct RbUiFrame {
    pub kind: RbUiFrameKind,
    /// Width over height.
    pub ratio: f32,
    pub fit: RbUiFit,
    /// How far down a crop of a taller picture keeps its rows (faces sit high).
    pub anchor: f32,
}

impl RbUiFrameKind {
    fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "person" => Self::Person,
            "group" => Self::Group,
            "place" => Self::Place,
            "film" | "show" => Self::Poster,
            "book" => Self::Book,
            "album" | "song" | "podcast" => Self::Album,
            "product" => Self::Product,
            "artwork" => Self::Artwork,
            "food" => Self::Food,
            "video" => Self::Video,
            "logo" => Self::Logo,
            _ => return None,
        })
    }

    /// An Image's own kind, else its template's. An Image naming an artist is
    /// album art, as the server's catalog lookup assumes.
    fn of(own: &str, template: Option<Self>, artist: &str) -> Self {
        Self::parse(own)
            .or(template)
            .unwrap_or(if artist.trim().is_empty() {
                Self::Photo
            } else {
                Self::Album
            })
    }

    fn frame(self) -> RbUiFrame {
        let ratio = match self {
            Self::Photo | Self::Group | Self::Place => 1.5,
            Self::Person => 0.75,
            Self::Poster | Self::Book => 2. / 3.,
            Self::Album | Self::Product | Self::Logo | Self::Face => 1.,
            Self::Artwork | Self::Food => 4. / 3.,
            Self::Video => 16. / 9.,
        };
        let anchor = match self {
            Self::Person => 0.18,
            Self::Face => 0.12,
            Self::Group => 0.3,
            Self::Photo | Self::Video => 0.35,
            _ => 0.5,
        };
        let fit = match self {
            Self::Product | Self::Logo => RbUiFit::Tile,
            Self::Artwork => RbUiFit::Backdrop,
            _ => RbUiFit::Fill,
        };
        RbUiFrame {
            kind: self,
            ratio,
            fit,
            anchor,
        }
    }
}

/// One picture a reply names. The shell looks `url` up in the reply's link
/// previews and shows only the server's checked copy, never the URL itself.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiPicture {
    /// The https image or page the reply named; `None` when it named none, or
    /// one that isn't a safe public link.
    pub url: Option<String>,
    /// The page a tap opens.
    pub link: Option<String>,
    pub title: String,
    pub frame: RbUiFrame,
    /// Still arriving: the reply is streaming and the server hasn't bound it.
    pub pending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiTemplateStyle {
    /// A profile card: the first picture beside a title, facts and text.
    Subject,
    /// Pictures of one subject as tiles.
    Gallery,
    /// Rows of thumbnail, title, subtitle and text.
    List,
    /// A sideways strip of tiles.
    Shelf,
    /// Round portraits with name and role.
    People,
    /// Two to four columns with aligned facts.
    Compare,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbUiFact {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiItem {
    pub title: String,
    pub subtitle: Option<String>,
    pub badge: Option<String>,
    /// In order; later pictures stand in for an earlier one that fails.
    pub pictures: Vec<RbUiPicture>,
    pub facts: Vec<RbUiFact>,
    pub markdown: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiTemplate {
    pub style: RbUiTemplateStyle,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub badge: Option<String>,
    /// The one frame every picture in the template uses.
    pub frame: RbUiFrame,
    /// A Subject or Gallery has exactly one item: the template itself.
    pub items: Vec<RbUiItem>,
}

/// A Slider's or Stepper's bounds and value, already snapped to its step.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiRange {
    pub label: String,
    pub bind: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub value: f64,
    pub display: String,
    /// The value one step down or up; `None` at the bound.
    pub decrement: Option<f64>,
    pub increment: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiOption {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbUiWeatherMetric {
    Temperature,
    Precipitation,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiHour {
    pub day: String,
    pub time: String,
    pub celsius: f64,
    pub rain: Option<u8>,
    pub condition: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiWeather {
    pub place: String,
    pub zone: String,
    pub fahrenheit: bool,
    pub hours: Vec<RbUiHour>,
    /// The charts to offer, first shown first.
    pub metrics: Vec<RbUiWeatherMetric>,
    pub highlight_start: Option<u32>,
    pub highlight_end: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum RbUiPart {
    /// Children top to bottom.
    Column {
        gap: f32,
        padding: f32,
        surface: RbUiSurface,
        tone: Option<RbUiTone>,
        align: RbUiAlign,
        justify: RbUiJustify,
    },
    /// Children side by side in up to `max_columns` columns, wrapping to keep
    /// each at least `min_column_width` points wide.
    Flow {
        max_columns: u32,
        min_column_width: f32,
        gap: f32,
        padding: f32,
        surface: RbUiSurface,
        tone: Option<RbUiTone>,
        align: RbUiAlign,
        justify: RbUiJustify,
    },
    Card {
        title: Option<String>,
        surface: RbUiSurface,
        tone: Option<RbUiTone>,
    },
    Section {
        title: Option<String>,
        subtitle: Option<String>,
    },
    /// Styles the text of its children.
    Text {
        size: RbUiTextSize,
        weight: RbUiTextWeight,
        align: RbUiAlign,
        tone: Option<RbUiTone>,
    },
    Quote {
        cite: Option<String>,
        tone: Option<RbUiTone>,
    },
    /// Small muted text.
    Caption,
    Callout {
        icon: RbUiCalloutIcon,
        tone: RbUiTone,
    },
    Prose {
        markdown: String,
    },
    Badge {
        label: String,
        tone: Option<RbUiTone>,
    },
    Divider,
    /// One child per tab, in order.
    Tabs {
        labels: Vec<String>,
    },
    /// A lone picture. `shared` means it sits beside others and fits its
    /// column at the frame's ratio instead of taking its own size.
    Picture {
        picture: RbUiPicture,
        caption: Option<String>,
        shared: bool,
    },
    Template {
        template: RbUiTemplate,
    },
    /// `value` is `None` when the expression can't be evaluated.
    Metric {
        label: String,
        value: Option<String>,
    },
    Rating {
        label: String,
        value: f64,
        max: f64,
    },
    Slider {
        control: RbUiRange,
    },
    Stepper {
        control: RbUiRange,
    },
    Toggle {
        label: String,
        bind: String,
        on: bool,
    },
    Choice {
        label: String,
        bind: String,
        options: Vec<RbUiOption>,
        selected: f64,
    },
    /// Restores every control to the reply's starting values.
    Reset {
        label: String,
    },
    /// A visual fence (`chart`, `timeline`, `graph`, `map`, `itinerary`) the
    /// shell already draws; `source` is its body.
    Visual {
        fence: String,
        source: String,
    },
    Weather {
        weather: RbUiWeather,
    },
    Tracks {
        title: String,
        tracks: Vec<String>,
        link: Option<String>,
    },
    /// A muted status line in place of a part that can't show yet or at all.
    Notice {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiNode {
    /// The component's position in the source, stable across re-lowering, for
    /// keying view state such as the selected tab.
    pub key: u32,
    pub part: RbUiPart,
    /// Indexes into [`RbUiTree::nodes`].
    pub children: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiTree {
    /// `nodes[0]` is the root column.
    pub nodes: Vec<RbUiNode>,
    /// What lenient parsing dropped or rewrote, for the block's source view.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbUiValue {
    pub name: String,
    pub value: f64,
}

/// Lowers a `ui` fence body. `values` are the controls the person has moved
/// (unknown names and out-of-range values are ignored); pass none for the
/// reply's starting state. `streaming` keeps a partial reply's finished parts
/// visible and marks unbound pictures as still loading.
#[uniffi::export]
pub fn rb_ui_lower(
    source: String,
    values: Vec<RbUiValue>,
    streaming: bool,
) -> Result<RbUiTree, RbError> {
    let doc = parse(&source, streaming).map_err(RbError::invalid)?;
    let defaults = match initial(&doc) {
        Ok(values) => values,
        // While the next control is arriving, keep completed siblings visible.
        Err(_) if streaming => {
            let mut values = Values::new();
            doc.root.walk(&mut |n| {
                if n.tag == "State"
                    && let Some(value) = option_value(n)
                {
                    values.insert(n.get("name").into(), value);
                }
            });
            values
        }
        Err(error) => return Err(RbError::invalid(error)),
    };
    let values = apply(&doc, defaults, &values);
    let mut lowering = Lowering {
        doc: &doc,
        values,
        unlinked: unlinked_controls(&doc),
        prose: link_prose(&doc),
        streaming,
        nodes: Vec::new(),
    };
    let root = lowering.push(0, column(10., 0., RbUiSurface::Plain, None));
    let children = lowering.children(&doc.root, None);
    lowering.nodes[root as usize].children = children;
    Ok(RbUiTree {
        nodes: lowering.nodes,
        notes: doc.notes.clone(),
    })
}

/// The person's control values over the defaults, each snapped to what its
/// control allows.
fn apply(doc: &Document, mut values: Values, changes: &[RbUiValue]) -> Values {
    // `initial` already refused a name bound by two controls.
    let mut controls: BTreeMap<String, Node> = BTreeMap::new();
    doc.root.walk(&mut |n| {
        if matches!(n.tag.as_str(), "Slider" | "Stepper" | "Toggle" | "Choice") {
            controls.insert(n.get("bind").to_owned(), n.clone());
        }
    });
    for change in changes {
        let Some(current) = values.get_mut(&change.name) else {
            continue;
        };
        if !change.value.is_finite() {
            continue;
        }
        let Some(control) = controls.get(&change.name) else {
            continue;
        };
        let next = match control.tag.as_str() {
            "Slider" | "Stepper" => Range::read(control).map(|r| r.snap(change.value)),
            "Toggle" => Some(if change.value >= 0.5 { 1. } else { 0. }),
            _ => control
                .children
                .iter()
                .filter_map(option_value)
                .find(|v| *v == change.value),
        };
        if let Some(next) = next {
            *current = next;
        }
    }
    values
}

struct Lowering<'a> {
    doc: &'a Document,
    values: Values,
    unlinked: BTreeSet<usize>,
    prose: BTreeMap<usize, String>,
    streaming: bool,
    nodes: Vec<RbUiNode>,
}

fn column(gap: f32, padding: f32, surface: RbUiSurface, tone: Option<RbUiTone>) -> RbUiPart {
    RbUiPart::Column {
        gap,
        padding,
        surface,
        tone,
        align: RbUiAlign::Fill,
        justify: RbUiJustify::Start,
    }
}

fn some(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn tone(raw: &str) -> Option<RbUiTone> {
    Some(match raw {
        "neutral" => RbUiTone::Neutral,
        "accent" => RbUiTone::Accent,
        "info" => RbUiTone::Info,
        "success" => RbUiTone::Success,
        "warning" => RbUiTone::Warning,
        "danger" => RbUiTone::Danger,
        _ => return None,
    })
}

/// A colored tone; neutral and unknown tones draw as the default.
fn accent(raw: &str) -> Option<RbUiTone> {
    tone(raw).filter(|t| *t != RbUiTone::Neutral)
}

/// Spacing steps 0-6 on the 4 pt grid; anything else falls back.
fn step(raw: &str, fallback: f32) -> f32 {
    raw.parse::<u8>()
        .map_or(fallback, |v| f32::from(v.min(6)) * 4.)
}

fn align(raw: &str) -> RbUiAlign {
    match raw {
        "start" => RbUiAlign::Start,
        "center" => RbUiAlign::Center,
        "end" => RbUiAlign::End,
        _ => RbUiAlign::Fill,
    }
}

fn justify(raw: &str) -> RbUiJustify {
    match raw {
        "center" => RbUiJustify::Center,
        "end" => RbUiJustify::End,
        "between" => RbUiJustify::Between,
        _ => RbUiJustify::Start,
    }
}

/// A Box asks for a raised surface explicitly or by naming a tone; a Card is
/// raised unless it says otherwise.
fn surface(raw: &str, card: bool, toned: bool) -> RbUiSurface {
    match raw {
        "sunken" => RbUiSurface::Sunken,
        "outline" => RbUiSurface::Outline,
        "raised" => RbUiSurface::Raised,
        "" if card || toned => RbUiSurface::Raised,
        _ => RbUiSurface::Plain,
    }
}

/// An http(s) URL with a plain host: no credentials, escapes, whitespace or
/// bidirectional controls that could disguise where it leads.
pub(crate) fn safe_link(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        || url.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '\\' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(authority, |(host, _)| host);
    !host.is_empty()
        && !authority.contains(['@', '%'])
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'))
}

fn money(value: f64) -> String {
    let digits = format!("{:.0}", value.abs());
    let mut out = String::from(if value < 0. { "−$" } else { "$" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn formatted(n: &Node, v: f64) -> String {
    let mut text = if n.get("format") == "currency" {
        money(v)
    } else {
        rb_format_number(v, 2)
    };
    text.push_str(n.get("suffix"));
    text
}

/// Links each Mention's name, at its first appearance in the block's prose,
/// to the page the Mention names. A phone has no hover card, so a Mention
/// without a safe page stays plain text.
fn link_prose(doc: &Document) -> BTreeMap<usize, String> {
    let mut mentions = Vec::new();
    let mut prose = Vec::new();
    doc.root.walk(&mut |n| match n.tag.as_str() {
        "Mention" if n.get("name").trim().chars().count() >= 2 && safe_link(n.get("url")) => {
            mentions.push((n.get("name").trim().to_owned(), n.get("url").to_owned()))
        }
        "#" if !n.text.is_empty() => prose.push((n.id, n.text.clone())),
        _ => {}
    });
    let mut changed = BTreeMap::new();
    for (name, url) in mentions {
        // Neither may break out of Markdown link syntax.
        if name.contains(['[', ']', '(', ')', '`']) || url.contains(['(', ')', '<', '>']) {
            continue;
        }
        for (id, text) in &mut prose {
            if let Some(at) = find_word(text, &name) {
                text.replace_range(at..at + name.len(), &format!("[{name}]({url})"));
                changed.insert(*id, text.clone());
                break;
            }
        }
    }
    changed
}

/// The first place `name` appears as a whole word outside an existing link.
fn find_word(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(offset) = text[from..].find(name) {
        let at = from + offset;
        let end = at + name.len();
        let before = text[..at].chars().next_back();
        let after = text[end..].chars().next();
        let bounded = before.is_none_or(|c| !c.is_alphanumeric() && c != '[')
            && after.is_none_or(|c| !c.is_alphanumeric() && c != ']');
        if bounded {
            return Some(at);
        }
        from = end;
    }
    None
}

fn trimmed_lines(text: &str) -> String {
    text.lines()
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join("\n")
}

impl Lowering<'_> {
    fn push(&mut self, key: usize, part: RbUiPart) -> u32 {
        self.nodes.push(RbUiNode {
            key: u32::try_from(key).unwrap_or(u32::MAX),
            part,
            children: Vec::new(),
        });
        (self.nodes.len() - 1) as u32
    }

    fn leaf(&mut self, n: &Node, part: RbUiPart) -> u32 {
        self.push(n.id, part)
    }

    fn container(&mut self, n: &Node, part: RbUiPart, shared: Option<RbUiFrameKind>) -> u32 {
        let index = self.push(n.id, part);
        let children = self.children(n, shared);
        self.nodes[index as usize].children = children;
        index
    }

    fn notice(&mut self, n: &Node, text: String) -> u32 {
        self.leaf(n, RbUiPart::Notice { text })
    }

    fn status(&self) -> &'static str {
        if self.streaming {
            "Loading…"
        } else {
            "unavailable"
        }
    }

    fn unavailable(&mut self, n: &Node, title: &str, what: &str) -> u32 {
        let status = self.status();
        let text = [title.trim(), what.trim(), status]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>();
        let text = match text.as_slice() {
            [only] => (*only).to_owned(),
            [first, rest @ ..] => format!("{first} · {}", rest.join(" ")),
            [] => String::new(),
        };
        self.notice(n, text)
    }

    fn visible(&self, n: &Node) -> bool {
        match n.tag.as_str() {
            "State" | "Mention" => false,
            "When" => shows(n, &self.values),
            _ => true,
        }
    }

    fn children(&mut self, n: &Node, shared: Option<RbUiFrameKind>) -> Vec<u32> {
        let visible: Vec<&Node> = n.children.iter().filter(|c| self.visible(c)).collect();
        visible.into_iter().map(|c| self.node(c, shared)).collect()
    }

    fn node(&mut self, n: &Node, shared: Option<RbUiFrameKind>) -> u32 {
        let label = n.get("label");
        if self.unlinked.contains(&n.id) {
            let title = if label.is_empty() {
                n.get("bind")
            } else {
                label
            };
            let status = if self.streaming {
                "Loading…"
            } else {
                "No linked result"
            };
            return self.notice(n, format!("{title} · {status}"));
        }
        let toned = accent(n.get("tone"));
        match n.tag.as_str() {
            "#" => {
                let text = self.prose.get(&n.id).unwrap_or(&n.text);
                let markdown = trimmed_lines(text);
                self.leaf(n, RbUiPart::Prose { markdown })
            }
            "Box" => {
                let gap = step(n.get("gap"), 8.);
                let padding = step(n.get("pad"), 0.);
                let surface = surface(n.get("surface"), false, toned.is_some());
                let (align, justify) = (align(n.get("align")), justify(n.get("justify")));
                let part = if n.get("direction") == "row" {
                    let count = n.children.iter().filter(|c| self.visible(c)).count();
                    RbUiPart::Flow {
                        max_columns: count.max(1) as u32,
                        min_column_width: 140.,
                        gap,
                        padding,
                        surface,
                        tone: toned,
                        align,
                        justify,
                    }
                } else {
                    RbUiPart::Column {
                        gap,
                        padding,
                        surface,
                        tone: toned,
                        align,
                        justify,
                    }
                };
                self.container(n, part, shared)
            }
            "Card" => {
                let part = RbUiPart::Card {
                    title: some(n.get("title")),
                    surface: surface(n.get("surface"), true, toned.is_some()),
                    tone: toned,
                };
                self.container(n, part, shared)
            }
            "Section" => {
                let part = RbUiPart::Section {
                    title: some(n.get("title")),
                    subtitle: some(n.get("subtitle")),
                };
                self.container(n, part, shared)
            }
            "Text" => {
                let size = match n.get("size") {
                    "title" => RbUiTextSize::Title,
                    "headline" => RbUiTextSize::Headline,
                    "small" => RbUiTextSize::Small,
                    "caption" => RbUiTextSize::Caption,
                    _ => RbUiTextSize::Body,
                };
                let weight = match n.get("weight") {
                    "bold" => RbUiTextWeight::Bold,
                    "medium" => RbUiTextWeight::Medium,
                    _ if matches!(size, RbUiTextSize::Title | RbUiTextSize::Headline) => {
                        RbUiTextWeight::Semibold
                    }
                    _ => RbUiTextWeight::Regular,
                };
                let part = RbUiPart::Text {
                    size,
                    weight,
                    align: align(n.get("align")),
                    tone: tone(n.get("tone")),
                };
                self.container(n, part, shared)
            }
            "Quote" => {
                let part = RbUiPart::Quote {
                    cite: some(n.get("cite")),
                    tone: toned,
                };
                self.container(n, part, shared)
            }
            "Caption" => self.container(n, RbUiPart::Caption, shared),
            "Callout" => {
                let icon = match n.get("icon") {
                    "umbrella" => RbUiCalloutIcon::Umbrella,
                    "tip" => RbUiCalloutIcon::Tip,
                    "warning" => RbUiCalloutIcon::Warning,
                    "success" => RbUiCalloutIcon::Success,
                    _ => RbUiCalloutIcon::Info,
                };
                let tone = toned.unwrap_or(match icon {
                    RbUiCalloutIcon::Warning => RbUiTone::Warning,
                    RbUiCalloutIcon::Success => RbUiTone::Success,
                    _ => RbUiTone::Info,
                });
                self.container(n, RbUiPart::Callout { icon, tone }, shared)
            }
            "Badge" => self.leaf(
                n,
                RbUiPart::Badge {
                    label: label.to_owned(),
                    tone: toned,
                },
            ),
            "Divider" => self.leaf(n, RbUiPart::Divider),
            "Row" | "Grid" => self.flow(n),
            "Tabs" => {
                let labels = n
                    .children
                    .iter()
                    .map(|tab| tab.get("label").to_owned())
                    .collect();
                let index = self.push(n.id, RbUiPart::Tabs { labels });
                let tabs = n
                    .children
                    .iter()
                    .map(|tab| {
                        self.container(tab, column(8., 0., RbUiSurface::Plain, None), shared)
                    })
                    .collect();
                self.nodes[index as usize].children = tabs;
                index
            }
            "Subject" | "Gallery" | "List" | "Shelf" | "People" | "Compare" => {
                let template = self.template(n);
                self.leaf(n, RbUiPart::Template { template })
            }
            "Image" => {
                let kind = shared
                    .unwrap_or_else(|| RbUiFrameKind::of(n.get("kind"), None, n.get("artist")));
                let picture = self.picture(n, kind);
                let caption = match self.doc.resources.get(&n.id) {
                    Some(Resource::Artwork { artist, .. }) => some(artist),
                    _ => None,
                };
                self.leaf(
                    n,
                    RbUiPart::Picture {
                        picture,
                        caption,
                        shared: shared.is_some(),
                    },
                )
            }
            "Metric" | "Rating" => self.metric(n),
            "Slider" | "Stepper" => self.range(n),
            "Toggle" | "Choice" | "Reset" => self.input(n),
            "Chart"
                if n.props.len() == 1 && n.props.contains_key("data") && n.children.is_empty() =>
            {
                self.savings(n)
            }
            "Chart" | "Timeline" | "Diagram" | "Map" | "Itinerary" => {
                match visual_source(n, &self.values) {
                    Ok((fence, source)) => self.leaf(
                        n,
                        RbUiPart::Visual {
                            fence: fence.to_owned(),
                            source,
                        },
                    ),
                    Err(_) if self.streaming => {
                        let tag = n.tag.clone();
                        self.unavailable(n, &tag, "")
                    }
                    Err(error) => self.notice(n, error.to_owned()),
                }
            }
            "Weather" => self.weather(n),
            "Tracks" => match self.doc.resources.get(&n.id) {
                Some(Resource::Artwork {
                    title,
                    source,
                    tracks,
                    ..
                }) => {
                    let part = RbUiPart::Tracks {
                        title: title.clone(),
                        tracks: tracks.iter().take(50).cloned().collect(),
                        link: safe_link(source).then(|| source.clone()),
                    };
                    self.leaf(n, part)
                }
                _ => {
                    let album = n.get("album").to_owned();
                    self.unavailable(n, &album, "Tracks")
                }
            },
            _ => self.container(n, column(8., 0., RbUiSurface::Plain, None), shared),
        }
    }

    /// Row and Grid: up to four columns. Wide visuals and controls ask for
    /// wider columns, and pictures side by side share one frame so they match
    /// in height.
    fn flow(&mut self, n: &Node) -> u32 {
        let visible: Vec<&Node> = n.children.iter().filter(|c| self.visible(c)).collect();
        let max_columns = n
            .get("columns")
            .parse::<usize>()
            .unwrap_or(n.children.len())
            .clamp(1, 4) as u32;
        let mut wide = false;
        let mut images = Vec::new();
        for child in &visible {
            child.walk(&mut |node| {
                wide |= matches!(
                    node.tag.as_str(),
                    "Chart" | "Diagram" | "Map" | "Timeline" | "Weather" | "Itinerary"
                );
                if node.tag == "Image" {
                    images.push(node.clone());
                }
            });
        }
        let min_column_width = if wide {
            350.
        } else if !visible.is_empty()
            && visible
                .iter()
                .all(|c| matches!(c.tag.as_str(), "Slider" | "Choice" | "Stepper" | "Toggle"))
        {
            180.
        } else {
            155.
        };
        let shared = (images.len() > 1).then(|| {
            template_kind(&Node {
                children: images,
                ..Node::default()
            })
        });
        let part = RbUiPart::Flow {
            max_columns,
            min_column_width,
            gap: 14.,
            padding: 0.,
            surface: RbUiSurface::Plain,
            tone: None,
            align: RbUiAlign::Start,
            justify: RbUiJustify::Start,
        };
        self.container(n, part, shared)
    }

    fn picture(&self, n: &Node, kind: RbUiFrameKind) -> RbUiPicture {
        let (url, source, title) = match self.doc.resources.get(&n.id) {
            Some(Resource::Artwork {
                url, source, title, ..
            }) => (url.as_str(), source.as_str(), title.as_str()),
            _ => (n.get("url"), "", n.get("query")),
        };
        let usable = url.starts_with("https://") && safe_link(url);
        let link = [source, url]
            .into_iter()
            .find(|u| safe_link(u))
            .map(str::to_owned);
        RbUiPicture {
            url: usable.then(|| url.to_owned()),
            link,
            title: title.trim().to_owned(),
            frame: kind.frame(),
            pending: !usable && self.streaming && n.get("url").is_empty(),
        }
    }

    fn item(&self, n: &Node, kind: RbUiFrameKind) -> RbUiItem {
        let pictures = n
            .children
            .iter()
            .filter(|c| c.tag == "Image")
            .map(|c| self.picture(c, kind))
            .collect();
        let facts = n
            .children
            .iter()
            .filter(|c| c.tag == "Fact")
            .map(|c| RbUiFact {
                label: c.get("label").to_owned(),
                value: c.get("value").to_owned(),
            })
            .collect();
        let markdown = n
            .children
            .iter()
            .filter(|c| c.tag == "#" && !c.text.is_empty())
            .map(|c| trimmed_lines(self.prose.get(&c.id).unwrap_or(&c.text)))
            .collect::<Vec<_>>()
            .join("\n\n");
        RbUiItem {
            title: n.get("title").trim().to_owned(),
            subtitle: some(n.get("subtitle")),
            badge: some(n.get("badge")),
            pictures,
            facts,
            markdown,
        }
    }

    fn template(&self, n: &Node) -> RbUiTemplate {
        let style = match n.tag.as_str() {
            "Subject" => RbUiTemplateStyle::Subject,
            "Gallery" => RbUiTemplateStyle::Gallery,
            "List" => RbUiTemplateStyle::List,
            "Shelf" => RbUiTemplateStyle::Shelf,
            "People" => RbUiTemplateStyle::People,
            _ => RbUiTemplateStyle::Compare,
        };
        let kind = if style == RbUiTemplateStyle::People {
            RbUiFrameKind::Face
        } else {
            template_kind(n)
        };
        let items = match style {
            RbUiTemplateStyle::Subject | RbUiTemplateStyle::Gallery => vec![self.item(n, kind)],
            _ => n
                .children
                .iter()
                .filter(|c| c.tag == "Item")
                .map(|c| self.item(c, kind))
                .collect(),
        };
        RbUiTemplate {
            style,
            title: some(n.get("title")),
            subtitle: some(n.get("subtitle")),
            badge: some(n.get("badge")),
            frame: kind.frame(),
            items,
        }
    }

    fn metric(&mut self, n: &Node) -> u32 {
        let label = n.get("label").to_owned();
        let Some(value) = eval(n.get("value"), &self.values) else {
            return self.leaf(n, RbUiPart::Metric { label, value: None });
        };
        if n.tag == "Rating" {
            let max = eval(n.get("max"), &self.values).unwrap_or(5.);
            if max <= 0. {
                return self.notice(n, label);
            }
            return self.leaf(n, RbUiPart::Rating { label, value, max });
        }
        let value = Some(formatted(n, value));
        self.leaf(n, RbUiPart::Metric { label, value })
    }

    fn range(&mut self, n: &Node) -> u32 {
        let bind = n.get("bind").to_owned();
        let (Some(range), Some(&value)) = (Range::read(n), self.values.get(&bind)) else {
            let what = if n.tag == "Slider" {
                "Check slider limits"
            } else {
                "Check stepper limits"
            };
            return self.notice(n, what.to_owned());
        };
        let label = match n.get("label") {
            "" => bind.clone(),
            label => label.to_owned(),
        };
        let neighbor = |by: f64| {
            let next = range.snap(value + by * range.step);
            (next != value).then_some(next)
        };
        let control = RbUiRange {
            label,
            bind,
            min: range.min,
            max: range.max,
            step: range.step,
            value,
            display: formatted(n, value),
            decrement: neighbor(-1.),
            increment: neighbor(1.),
        };
        let part = if n.tag == "Slider" {
            RbUiPart::Slider { control }
        } else {
            RbUiPart::Stepper { control }
        };
        self.leaf(n, part)
    }

    fn input(&mut self, n: &Node) -> u32 {
        let label = n.get("label");
        if n.tag == "Reset" {
            let label = if label.is_empty() { "Reset" } else { label }.to_owned();
            return self.leaf(n, RbUiPart::Reset { label });
        }
        let bind = n.get("bind").to_owned();
        let Some(&current) = self.values.get(&bind) else {
            let label = label.to_owned();
            return self.unavailable(n, &label, "Control");
        };
        let label = if label.is_empty() {
            bind.clone()
        } else {
            label.to_owned()
        };
        let part = if n.tag == "Toggle" {
            RbUiPart::Toggle {
                label,
                bind,
                on: current == 1.,
            }
        } else {
            let options = n
                .children
                .iter()
                .filter_map(|opt| {
                    Some(RbUiOption {
                        label: opt.get("label").to_owned(),
                        value: option_value(opt)?,
                    })
                })
                .collect();
            RbUiPart::Choice {
                label,
                bind,
                options,
                selected: current,
            }
        };
        self.leaf(n, part)
    }

    /// A savings projection: deposits against the compounding balance.
    fn savings(&mut self, n: &Node) -> u32 {
        let Some(points) = projection(n.get("data"), &self.values) else {
            return self.notice(n, "Check the projection inputs".into());
        };
        let Some(last) = points.last().copied() else {
            return self.notice(n, "Check the projection inputs".into());
        };
        let year = points.len() - 1;
        let summary = format!(
            "{} deposited · {} growth · **Year {year} · {}**",
            money(last.paid),
            money(last.total - last.paid),
            money(last.total)
        );
        let chart = json!({
            "type": "line",
            "categories": (0..points.len())
                .map(|y| if y == 0 { "Now".to_owned() } else { format!("{y} yr") })
                .collect::<Vec<_>>(),
            "y": {"unit": "$"},
            "series": [
                {"name": "Deposits", "values": points.iter().map(|p| p.paid).collect::<Vec<_>>()},
                {"name": "Balance", "values": points.iter().map(|p| p.total).collect::<Vec<_>>()}
            ]
        });
        let index = self.push(n.id, column(6., 0., RbUiSurface::Plain, None));
        let text = self.push(n.id, RbUiPart::Prose { markdown: summary });
        let visual = self.push(
            n.id,
            RbUiPart::Visual {
                fence: "chart".into(),
                source: chart.to_string(),
            },
        );
        self.nodes[index as usize].children = vec![text, visual];
        index
    }

    fn weather(&mut self, n: &Node) -> u32 {
        let Some(Resource::Forecast {
            place,
            zone,
            hours,
            fahrenheit,
        }) = self.doc.resources.get(&n.id)
        else {
            let location = n.get("location").to_owned();
            return self.unavailable(n, &location, "Forecast");
        };
        if hours.is_empty() {
            let place = place.clone();
            return self.unavailable(n, &place, "Forecast");
        }
        let count = n
            .get("hours")
            .parse::<usize>()
            .unwrap_or(12)
            .clamp(1, 24)
            .min(hours.len());
        let hours: Vec<RbUiHour> = hours[..count]
            .iter()
            .map(|h| {
                let (day, time) = h.time.split_once('T').unwrap_or(("", h.time.as_str()));
                RbUiHour {
                    day: day.to_owned(),
                    time: time.to_owned(),
                    celsius: h.celsius,
                    rain: h.rain,
                    condition: h.condition.clone(),
                }
            })
            .collect();
        let mut metrics: Vec<RbUiWeatherMetric> = n
            .children
            .iter()
            .filter_map(|c| match c.tag.as_str() {
                "PrecipitationChart" => Some(RbUiWeatherMetric::Precipitation),
                "TemperatureChart" => Some(RbUiWeatherMetric::Temperature),
                _ => None,
            })
            .collect();
        if metrics.is_empty() {
            metrics = vec![
                RbUiWeatherMetric::Temperature,
                RbUiWeatherMetric::Precipitation,
            ];
        }
        metrics.dedup();
        metrics.truncate(2);
        let highlight = n
            .children
            .iter()
            .find(|c| c.tag == "Highlight")
            .and_then(|h| {
                let start = hours.iter().position(|x| x.time == h.get("from"))?;
                let end = hours.iter().rposition(|x| x.time == h.get("to"))?;
                (start < end).then_some((start as u32, end as u32))
            });
        let weather = RbUiWeather {
            place: place.clone(),
            zone: zone.replace('_', " "),
            fahrenheit: *fahrenheit,
            hours,
            metrics,
            highlight_start: highlight.map(|(a, _)| a),
            highlight_end: highlight.map(|(_, b)| b),
        };
        self.leaf(n, RbUiPart::Weather { weather })
    }
}

/// The template's kind, else the kind most of its pictures name (ties go to
/// the first written). One template holds one kind, so its frames match.
fn template_kind(n: &Node) -> RbUiFrameKind {
    if let Some(kind) = RbUiFrameKind::parse(n.get("kind")) {
        return kind;
    }
    let mut seen: Vec<(RbUiFrameKind, usize)> = Vec::new();
    n.walk(&mut |c| {
        if c.tag == "Image" {
            let kind = RbUiFrameKind::of(c.get("kind"), None, c.get("artist"));
            match seen.iter_mut().find(|(k, _)| *k == kind) {
                Some((_, count)) => *count += 1,
                None => seen.push((kind, 1)),
            }
        }
    });
    let mut best: Option<(RbUiFrameKind, usize)> = None;
    for (kind, count) in seen {
        if best.is_none_or(|(_, top)| count > top) {
            best = Some((kind, count));
        }
    }
    best.map_or(RbUiFrameKind::Photo, |(kind, _)| kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(source: &str) -> RbUiTree {
        rb_ui_lower(source.into(), vec![], false).expect(source)
    }

    fn parts(tree: &RbUiTree) -> Vec<&RbUiPart> {
        tree.nodes.iter().map(|n| &n.part).collect()
    }

    fn top(tree: &RbUiTree) -> Vec<&RbUiPart> {
        tree.nodes[0]
            .children
            .iter()
            .map(|&i| &tree.nodes[i as usize].part)
            .collect()
    }

    #[test]
    fn a_subject_names_its_pictures_for_the_server_to_check() {
        let tree = lower(
            r#"<Subject title="Dua Lipa" subtitle="Singer" kind="person"><Image url="https://a.example/1.jpg"/><Image url="javascript:alert(1)"/><Image url="http://a.example/plain.jpg"/><Fact label="Born" value="1995"/>English singer.</Subject>"#,
        );
        let shown = top(&tree);
        let [RbUiPart::Template { template }] = shown[..] else {
            panic!("{:?}", parts(&tree));
        };
        assert_eq!(template.style, RbUiTemplateStyle::Subject);
        assert_eq!(template.frame.kind, RbUiFrameKind::Person);
        let item = &template.items[0];
        assert_eq!(item.title, "Dua Lipa");
        let urls: Vec<_> = item.pictures.iter().map(|p| p.url.as_deref()).collect();
        // Only a safe https link may load; a plain http page can still open.
        assert_eq!(urls, [Some("https://a.example/1.jpg"), None, None]);
        assert_eq!(
            item.pictures[2].link.as_deref(),
            Some("http://a.example/plain.jpg")
        );
        assert_eq!(item.pictures[1].link, None);
        assert_eq!(
            item.facts,
            [RbUiFact {
                label: "Born".into(),
                value: "1995".into()
            }]
        );
        assert_eq!(item.markdown, "English singer.");
    }

    #[test]
    fn pictures_side_by_side_share_the_most_common_frame() {
        let tree = lower(
            r#"<Row><Image url="https://a.example/a" kind="person"/><Image url="https://a.example/b" kind="person"/><Image url="https://a.example/c" kind="place"/></Row><Image url="https://a.example/d" kind="place"/>"#,
        );
        let frames: Vec<_> = parts(&tree)
            .into_iter()
            .filter_map(|p| match p {
                RbUiPart::Picture {
                    picture, shared, ..
                } => Some((picture.frame.kind, *shared)),
                _ => None,
            })
            .collect();
        assert_eq!(
            frames,
            [
                (RbUiFrameKind::Person, true),
                (RbUiFrameKind::Person, true),
                (RbUiFrameKind::Person, true),
                (RbUiFrameKind::Place, false)
            ]
        );
        let RbUiPart::Flow {
            max_columns,
            min_column_width,
            ..
        } = top(&tree)[0]
        else {
            panic!()
        };
        assert_eq!((*max_columns, *min_column_width), (3, 155.));
    }

    #[test]
    fn controls_drive_metrics_and_when_through_new_values() {
        let source = r#"<State name="rides" value={9}/><Stepper label="Rides" bind="rides" min={1} max={10}/><Metric label="Cost" value={rides*4} format="currency"/><When bind="rides" above={9}>Get the pass</When>"#;
        let tree = lower(source);
        let shown = top(&tree);
        let RbUiPart::Stepper { control } = shown[0] else {
            panic!("{shown:?}")
        };
        assert_eq!(
            (control.value, control.decrement, control.increment),
            (9., Some(8.), Some(10.))
        );
        assert_eq!(
            shown[1],
            &RbUiPart::Metric {
                label: "Cost".into(),
                value: Some("$36".into())
            }
        );
        assert_eq!(shown.len(), 2, "the When is hidden at 9");

        // Out of range snaps to the bound; unknown names are ignored.
        let moved = rb_ui_lower(
            source.into(),
            vec![
                RbUiValue {
                    name: "rides".into(),
                    value: 25.,
                },
                RbUiValue {
                    name: "other".into(),
                    value: 1.,
                },
            ],
            false,
        )
        .unwrap();
        let shown = top(&moved);
        let RbUiPart::Stepper { control } = shown[0] else {
            panic!()
        };
        assert_eq!((control.value, control.increment), (10., None));
        assert!(matches!(shown[1], RbUiPart::Metric { value: Some(v), .. } if v == "$40"));
        assert_eq!(shown.len(), 3, "the When shows above 9");
    }

    #[test]
    fn a_control_nothing_reads_says_so_instead_of_pretending() {
        let tree = lower(r#"<State name="n" value={1}/><Toggle label="Pass" bind="n"/>"#);
        assert_eq!(
            top(&tree)[0],
            &RbUiPart::Notice {
                text: "Pass · No linked result".into()
            }
        );
    }

    #[test]
    fn bound_album_art_and_forecasts_come_from_the_reply_data() {
        let body = format!(
            "<Image query=\"Future Nostalgia\" artist=\"Dua Lipa\"/><Weather location=\"Ashland\"><PrecipitationChart/><Highlight from=\"10:00\" to=\"12:00\"/></Weather><Tracks album=\"Missing\"/>{}{}",
            vesper_proto::composition::DATA,
            json!({
                "1": {"kind":"artwork","title":"Future Nostalgia","artist":"Dua Lipa","url":"https://img.example/fn.jpg","source":"https://music.example/fn","tracks":["Levitating"]},
                "2": {"kind":"forecast","place":"Ashland","zone":"America/Los_Angeles","fahrenheit":true,"hours":[
                    {"time":"2026-12-24T09:00","celsius":4.0,"rain":10,"condition":"Cloudy"},
                    {"time":"2026-12-24T10:00","celsius":5.0,"rain":20,"condition":"Rain"},
                    {"time":"2026-12-24T11:00","celsius":6.0,"rain":null,"condition":"Rain"},
                    {"time":"2026-12-24T12:00","celsius":6.5,"rain":60,"condition":"Rain"}
                ]}
            })
        );
        let tree = lower(&body);
        let shown = top(&tree);
        let RbUiPart::Picture {
            picture, caption, ..
        } = shown[0]
        else {
            panic!("{shown:?}")
        };
        assert_eq!(picture.url.as_deref(), Some("https://img.example/fn.jpg"));
        assert_eq!(picture.link.as_deref(), Some("https://music.example/fn"));
        assert_eq!(picture.frame.kind, RbUiFrameKind::Album);
        assert_eq!(caption.as_deref(), Some("Dua Lipa"));
        let RbUiPart::Weather { weather } = shown[1] else {
            panic!("{shown:?}")
        };
        assert_eq!(weather.zone, "America/Los Angeles");
        assert_eq!(weather.metrics, [RbUiWeatherMetric::Precipitation]);
        assert_eq!(weather.hours[1].time, "10:00");
        assert_eq!(weather.hours[0].day, "2026-12-24");
        assert_eq!(
            (weather.highlight_start, weather.highlight_end),
            (Some(1), Some(3))
        );
        assert_eq!(
            shown[2],
            &RbUiPart::Notice {
                text: "Missing · Tracks unavailable".into()
            }
        );
    }

    #[test]
    fn a_streaming_reply_marks_unbound_pictures_as_loading() {
        let tree = rb_ui_lower(r#"<Image query="Lake Tahoe"/>"#.into(), vec![], true).unwrap();
        let shown = top(&tree);
        let [RbUiPart::Picture { picture, .. }] = shown[..] else {
            panic!()
        };
        assert!(picture.pending && picture.url.is_none());
        let done = lower(r#"<Image query="Lake Tahoe"/>"#);
        let shown = top(&done);
        let [RbUiPart::Picture { picture, .. }] = shown[..] else {
            panic!()
        };
        assert!(!picture.pending);
    }

    #[test]
    fn mentions_link_their_first_whole_word_to_a_safe_page() {
        let tree = lower(
            r#"<Mention name="Ada" url="https://a.example/ada"><Image url="https://a.example/1"/></Mention><Mention name="Bob" url="javascript:x"/>Adam met Ada and Bob."#,
        );
        assert_eq!(
            top(&tree),
            [&RbUiPart::Prose {
                markdown: "Adam met [Ada](https://a.example/ada) and Bob.".into()
            }]
        );
    }

    #[test]
    fn visuals_become_the_fences_the_shell_already_draws() {
        let tree = lower(
            r#"<State name="n" value={2}/><Stepper bind="n" min={1} max={5}/><Chart type="bar" categories="A,B"><Series name="S" values="n,n*2"/></Chart><Chart data="projection(n,2,5)"/>"#,
        );
        let shown = top(&tree);
        let RbUiPart::Visual { fence, source } = shown[1] else {
            panic!("{shown:?}")
        };
        assert_eq!(fence, "chart");
        let spec: serde_json::Value = serde_json::from_str(source).unwrap();
        assert_eq!(spec["series"][0]["values"], json!([2.0, 4.0]));
        let RbUiPart::Column { .. } = shown[2] else {
            panic!("{shown:?}")
        };
        let savings: Vec<_> = tree.nodes[tree.nodes[0].children[2] as usize]
            .children
            .iter()
            .map(|&i| &tree.nodes[i as usize].part)
            .collect();
        assert!(
            matches!(savings[0], RbUiPart::Prose { markdown } if markdown.contains("Year 2")),
            "{savings:?}"
        );
        assert!(matches!(savings[1], RbUiPart::Visual { fence, .. } if fence == "chart"));
    }

    #[test]
    fn layout_primitives_keep_their_bounded_styles() {
        let tree = lower(
            r#"<Card title="Plan" tone="accent"><Box direction="row" gap={9} pad={2}><Badge label="New" tone="success"/><Text size="title" tone="neutral">Hello</Text></Box><Divider/><Quote cite="Ada">Notes</Quote><Callout icon="warning">Careful</Callout></Card><Tabs><Tab label="One">A</Tab><Tab label="Two">B</Tab></Tabs>"#,
        );
        let shown = top(&tree);
        assert_eq!(
            shown[0],
            &RbUiPart::Card {
                title: Some("Plan".into()),
                surface: RbUiSurface::Raised,
                tone: Some(RbUiTone::Accent)
            }
        );
        let card = &tree.nodes[tree.nodes[0].children[0] as usize];
        let inside: Vec<_> = card
            .children
            .iter()
            .map(|&i| &tree.nodes[i as usize].part)
            .collect();
        assert!(matches!(
            inside[0],
            RbUiPart::Flow {
                gap: 24.,
                padding: 8.,
                max_columns: 2,
                min_column_width: 140.,
                ..
            }
        ));
        assert!(matches!(inside[1], RbUiPart::Divider));
        assert!(matches!(inside[2], RbUiPart::Quote { cite: Some(c), .. } if c == "Ada"));
        assert_eq!(
            inside[3],
            &RbUiPart::Callout {
                icon: RbUiCalloutIcon::Warning,
                tone: RbUiTone::Warning
            }
        );
        let row = &tree.nodes[card.children[0] as usize];
        assert!(matches!(
            tree.nodes[row.children[1] as usize].part,
            RbUiPart::Text {
                size: RbUiTextSize::Title,
                weight: RbUiTextWeight::Semibold,
                tone: Some(RbUiTone::Neutral),
                ..
            }
        ));
        assert_eq!(
            shown[1],
            &RbUiPart::Tabs {
                labels: vec!["One".into(), "Two".into()]
            }
        );
        let tabs = &tree.nodes[tree.nodes[0].children[1] as usize];
        assert_eq!(tabs.children.len(), 2);
    }

    #[test]
    fn invalid_layouts_are_errors_and_streaming_keeps_partial_parts() {
        assert!(rb_ui_lower("<Row>".into(), vec![], false).is_err());
        assert!(rb_ui_lower("<script/>".into(), vec![], false).is_err());
        let partial = rb_ui_lower(
            r#"<Card title="A">Hi</Card><Row><Image url="https://a.ex"#.into(),
            vec![],
            true,
        )
        .unwrap();
        assert!(matches!(top(&partial)[0], RbUiPart::Card { .. }));
    }

    #[test]
    fn safe_links_reject_disguised_hosts() {
        for ok in [
            "https://a.example/x?y=1",
            "http://a.example:8080/",
            "https://[::1]/",
        ] {
            assert!(safe_link(ok), "{ok}");
        }
        for bad in [
            "https://user@a.example/",
            "https://a%2eexample/",
            "https://a.example/\u{202e}gpj",
            "https:// a.example",
            "javascript://a.example",
            "ftp://a.example",
            "https://",
        ] {
            assert!(!safe_link(bad), "{bad}");
        }
    }
}
