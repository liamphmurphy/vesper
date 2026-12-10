//! Designs schema models, canonical JSON encoding, rounding, hex normalization, and ID generation.
//! Parity with `server/internal/design/schema.go` and `web/lib/designs/schema.ts`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignNodeType {
    Frame,
    Component,
    Group,
    Section,
    Shape,
    Path,
    Text,
    Image,
    Instance,
    Sticky,
    Connector,
}

impl DesignNodeType {
    pub fn is_container(self) -> bool {
        matches!(
            self,
            Self::Frame | Self::Component | Self::Group | Self::Section
        )
    }

    pub fn is_board(self) -> bool {
        matches!(self, Self::Frame | Self::Component | Self::Section)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Component => "component",
            Self::Group => "group",
            Self::Section => "section",
            Self::Shape => "shape",
            Self::Path => "path",
            Self::Text => "text",
            Self::Image => "image",
            Self::Instance => "instance",
            Self::Sticky => "sticky",
            Self::Connector => "connector",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignGradientPaint {
    #[serde(default = "default_gradient_angle")]
    pub angle: f64,
    pub stops: Vec<String>,
}

fn default_gradient_angle() -> f64 {
    90.0
}

#[derive(Debug, Clone, PartialEq)]
pub enum DesignPaint {
    Color(String),
    Gradient(DesignGradientPaint),
}

impl<'de> Deserialize<'de> for DesignPaint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(deserializer)?;
        match v {
            Value::String(s) => Ok(Self::Color(s)),
            Value::Object(_) => {
                let g: DesignGradientPaint =
                    serde_json::from_value(v).map_err(de::Error::custom)?;
                Ok(Self::Gradient(g))
            }
            _ => Err(de::Error::custom(
                "expected color string or gradient object",
            )),
        }
    }
}

impl Serialize for DesignPaint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Color(s) => serializer.serialize_str(&upper_hex(s)),
            Self::Gradient(g) => {
                let mut m = Map::new();
                m.insert("angle".to_string(), json_num(round2(g.angle)));
                let stops: Vec<Value> = g
                    .stops
                    .iter()
                    .map(|s| Value::String(upper_hex(s)))
                    .collect();
                m.insert("stops".to_string(), Value::Array(stops));
                Value::Object(m).serialize(serializer)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DesignResolvedPaint {
    Color(String),
    Gradient {
        angle: f64,
        start: String,
        end: String,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct DesignRun {
    pub text: String,
    #[serde(default = "default_font_size")]
    pub size: f64,
    #[serde(default)]
    pub weight: Option<i32>,
    #[serde(default)]
    pub bold: Option<bool>,
    #[serde(default)]
    pub italic: Option<bool>,
    #[serde(default)]
    pub underline: Option<bool>,
    #[serde(default)]
    pub strike: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub highlight: Option<String>,
}

fn default_font_size() -> f64 {
    16.0
}

impl DesignRun {
    pub fn effective_weight(&self) -> i32 {
        self.weight
            .unwrap_or(if self.bold.unwrap_or(false) { 700 } else { 400 })
    }
}

impl Serialize for DesignRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut m = Map::new();
        m.insert("text".to_string(), Value::String(self.text.clone()));
        m.insert("size".to_string(), json_num(round2(self.size)));
        let w = self.effective_weight();
        if w != 400 {
            m.insert("weight".to_string(), Value::from(w));
        }
        if self.italic == Some(true) {
            m.insert("italic".to_string(), Value::Bool(true));
        }
        if self.underline == Some(true) {
            m.insert("underline".to_string(), Value::Bool(true));
        }
        if self.strike == Some(true) {
            m.insert("strike".to_string(), Value::Bool(true));
        }
        if let Some(ref color) = self.color {
            m.insert("color".to_string(), Value::String(upper_hex(color)));
        }
        if let Some(ref highlight) = self.highlight {
            m.insert("highlight".to_string(), Value::String(upper_hex(highlight)));
        }
        Value::Object(m).serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct DesignParagraph {
    pub runs: Vec<DesignRun>,
    #[serde(default)]
    pub align: Option<String>,
    #[serde(default)]
    pub bullet: Option<String>,
    #[serde(default)]
    pub level: Option<i32>,
    #[serde(default, rename = "spaceBefore")]
    pub space_before: Option<f64>,
    #[serde(default, rename = "lineSpacing")]
    pub line_spacing: Option<f64>,
}

impl Serialize for DesignParagraph {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut m = Map::new();
        m.insert(
            "runs".to_string(),
            serde_json::to_value(&self.runs).unwrap_or(Value::Array(vec![])),
        );
        if let Some(ref align) = self.align {
            m.insert("align".to_string(), Value::String(align.clone()));
        }
        if let Some(ref bullet) = self.bullet {
            m.insert("bullet".to_string(), Value::String(bullet.clone()));
        }
        if let Some(level) = self.level
            && level != 0
        {
            m.insert("level".to_string(), Value::from(level));
        }
        if let Some(sb) = self.space_before
            && sb != 0.0
        {
            m.insert("spaceBefore".to_string(), json_num(round2(sb)));
        }
        if let Some(ls) = self.line_spacing
            && ls != 1.0
        {
            m.insert("lineSpacing".to_string(), json_num(round2(ls)));
        }
        Value::Object(m).serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTextBox {
    pub paragraphs: Vec<DesignParagraph>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valign: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignSizing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignAutoLayout {
    pub direction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignConstraints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<DesignPaint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignEndpoint {
    pub node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct DesignCrop {
    #[serde(default)]
    pub l: f64,
    #[serde(default)]
    pub t: f64,
    #[serde(default)]
    pub r: f64,
    #[serde(default)]
    pub b: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DesignNode {
    pub id: String,
    pub node_type: DesignNodeType,
    pub name: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub rotation: Option<f64>,
    pub opacity: Option<f64>,
    pub visible: Option<bool>,
    pub locked: Option<bool>,
    pub sizing: Option<DesignSizing>,
    pub absolute: Option<bool>,
    pub constraints: Option<DesignConstraints>,
    pub fill: Option<DesignPaint>,
    pub stroke: Option<String>,
    pub stroke_width: Option<f64>,
    pub dash: Option<String>,
    pub children: Option<Vec<DesignNode>>,
    pub radius: Option<f64>,
    pub clip: Option<bool>,
    pub mode: Option<DesignMode>,
    pub auto_layout: Option<DesignAutoLayout>,
    pub preset: Option<String>,
    pub linked_tickets: Option<Vec<String>>,
    pub linked_paths: Option<Vec<String>>,
    pub shape: Option<String>,
    pub shape_text: Option<DesignTextBox>,
    pub d: Option<String>,
    pub cap: Option<String>,
    pub join: Option<String>,
    pub paragraphs: Option<Vec<DesignParagraph>>,
    pub valign: Option<String>,
    pub asset: Option<String>,
    pub fit: Option<String>,
    pub crop: Option<DesignCrop>,
    pub alt: Option<String>,
    pub component: Option<String>,
    pub overrides: Option<BTreeMap<String, DesignOverride>>,
    pub sticky_text: Option<String>,
    pub sticky_color: Option<String>,
    pub author: Option<String>,
    pub from: Option<DesignEndpoint>,
    pub to: Option<DesignEndpoint>,
    pub route: Option<String>,
    pub label: Option<String>,
    pub start_arrow: Option<String>,
    pub end_arrow: Option<String>,
    pub points: Option<Vec<Vec<f64>>>,
}

impl DesignNode {
    pub fn empty(id: String, node_type: DesignNodeType) -> Self {
        Self {
            id,
            node_type,
            name: None,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            rotation: None,
            opacity: None,
            visible: None,
            locked: None,
            sizing: None,
            absolute: None,
            constraints: None,
            fill: None,
            stroke: None,
            stroke_width: None,
            dash: None,
            children: None,
            radius: None,
            clip: None,
            mode: None,
            auto_layout: None,
            preset: None,
            linked_tickets: None,
            linked_paths: None,
            shape: None,
            shape_text: None,
            d: None,
            cap: None,
            join: None,
            paragraphs: None,
            valign: None,
            asset: None,
            fit: None,
            crop: None,
            alt: None,
            component: None,
            overrides: None,
            sticky_text: None,
            sticky_color: None,
            author: None,
            from: None,
            to: None,
            route: None,
            label: None,
            start_arrow: None,
            end_arrow: None,
            points: None,
        }
    }
}

#[derive(Deserialize)]
struct RawDesignNode {
    id: String,
    #[serde(rename = "type")]
    node_type: DesignNodeType,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    w: f64,
    #[serde(default)]
    h: f64,
    #[serde(default)]
    rotation: Option<f64>,
    #[serde(default)]
    opacity: Option<f64>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    locked: Option<bool>,
    #[serde(default)]
    sizing: Option<DesignSizing>,
    #[serde(default)]
    absolute: Option<bool>,
    #[serde(default)]
    constraints: Option<DesignConstraints>,
    #[serde(default)]
    fill: Option<DesignPaint>,
    #[serde(default)]
    stroke: Option<String>,
    #[serde(default)]
    stroke_width: Option<f64>,
    #[serde(default)]
    dash: Option<String>,
    #[serde(default)]
    children: Option<Vec<DesignNode>>,
    #[serde(default)]
    radius: Option<f64>,
    #[serde(default)]
    clip: Option<bool>,
    #[serde(default)]
    mode: Option<DesignMode>,
    #[serde(default)]
    auto_layout: Option<DesignAutoLayout>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    linked_tickets: Option<Vec<String>>,
    #[serde(default)]
    linked_paths: Option<Vec<String>>,
    #[serde(default)]
    shape: Option<String>,
    #[serde(default)]
    text: Option<Value>,
    #[serde(default)]
    d: Option<String>,
    #[serde(default)]
    cap: Option<String>,
    #[serde(default)]
    join: Option<String>,
    #[serde(default)]
    paragraphs: Option<Vec<DesignParagraph>>,
    #[serde(default)]
    valign: Option<String>,
    #[serde(default)]
    asset: Option<String>,
    #[serde(default)]
    fit: Option<String>,
    #[serde(default)]
    crop: Option<DesignCrop>,
    #[serde(default)]
    alt: Option<String>,
    #[serde(default)]
    component: Option<String>,
    #[serde(default)]
    overrides: Option<BTreeMap<String, DesignOverride>>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    from: Option<DesignEndpoint>,
    #[serde(default)]
    to: Option<DesignEndpoint>,
    #[serde(default)]
    route: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    start_arrow: Option<String>,
    #[serde(default)]
    end_arrow: Option<String>,
    #[serde(default)]
    points: Option<Vec<Vec<f64>>>,
}

impl<'de> Deserialize<'de> for DesignNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawDesignNode::deserialize(deserializer)?;
        let (shape_text, sticky_text) = match raw.node_type {
            DesignNodeType::Shape => {
                let st = match raw.text {
                    Some(v) if !v.is_null() => Some(
                        serde_json::from_value::<DesignTextBox>(v).map_err(de::Error::custom)?,
                    ),
                    _ => None,
                };
                (st, None)
            }
            DesignNodeType::Sticky => {
                let txt = match raw.text {
                    Some(Value::String(s)) => s,
                    _ => String::new(),
                };
                (None, Some(txt))
            }
            _ => (None, None),
        };
        Ok(Self {
            id: raw.id,
            node_type: raw.node_type,
            name: raw.name,
            x: raw.x,
            y: raw.y,
            w: raw.w,
            h: raw.h,
            rotation: raw.rotation,
            opacity: raw.opacity,
            visible: raw.visible,
            locked: raw.locked,
            sizing: raw.sizing,
            absolute: raw.absolute,
            constraints: raw.constraints,
            fill: raw.fill,
            stroke: raw.stroke,
            stroke_width: raw.stroke_width,
            dash: raw.dash,
            children: raw.children,
            radius: raw.radius,
            clip: raw.clip,
            mode: raw.mode,
            auto_layout: raw.auto_layout,
            preset: raw.preset,
            linked_tickets: raw.linked_tickets,
            linked_paths: raw.linked_paths,
            shape: raw.shape,
            shape_text,
            d: raw.d,
            cap: raw.cap,
            join: raw.join,
            paragraphs: raw.paragraphs,
            valign: raw.valign,
            asset: raw.asset,
            fit: raw.fit,
            crop: raw.crop,
            alt: raw.alt,
            component: raw.component,
            overrides: raw.overrides,
            sticky_text,
            sticky_color: raw.color,
            author: raw.author,
            from: raw.from,
            to: raw.to,
            route: raw.route,
            label: raw.label,
            start_arrow: raw.start_arrow,
            end_arrow: raw.end_arrow,
            points: raw.points,
        })
    }
}

impl Serialize for DesignNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut m = Map::new();
        m.insert("id".to_string(), Value::String(self.id.clone()));
        m.insert(
            "type".to_string(),
            Value::String(self.node_type.as_str().to_string()),
        );
        if let Some(ref name) = self.name {
            m.insert("name".to_string(), Value::String(name.clone()));
        }
        if self.visible == Some(false) {
            m.insert("visible".to_string(), Value::Bool(false));
        }

        if self.node_type == DesignNodeType::Connector {
            if let Some(ref from) = self.from {
                m.insert(
                    "from".to_string(),
                    serde_json::to_value(from).map_err(serde::ser::Error::custom)?,
                );
            }
            if let Some(ref to) = self.to {
                m.insert(
                    "to".to_string(),
                    serde_json::to_value(to).map_err(serde::ser::Error::custom)?,
                );
            }
            if let Some(ref route) = self.route {
                m.insert("route".to_string(), Value::String(route.clone()));
            }
            if let Some(ref label) = self.label {
                m.insert("label".to_string(), Value::String(label.clone()));
            }
            if let Some(ref stroke) = self.stroke {
                m.insert("stroke".to_string(), Value::String(upper_hex(stroke)));
            }
            if let Some(sw) = self.stroke_width {
                m.insert("stroke_width".to_string(), json_num(round2(sw)));
            }
            if let Some(ref dash) = self.dash {
                m.insert("dash".to_string(), Value::String(dash.clone()));
            }
            if let Some(ref sa) = self.start_arrow {
                m.insert("start_arrow".to_string(), Value::String(sa.clone()));
            }
            if let Some(ref ea) = self.end_arrow {
                m.insert("end_arrow".to_string(), Value::String(ea.clone()));
            }
            if let Some(ref pts) = self.points {
                let rounded: Vec<Value> = pts
                    .iter()
                    .map(|pair| Value::Array(pair.iter().map(|&v| json_num(round2(v))).collect()))
                    .collect();
                m.insert("points".to_string(), Value::Array(rounded));
            }
            return Value::Object(m).serialize(serializer);
        }

        // Common box fields
        m.insert("x".to_string(), json_num(round2(self.x)));
        m.insert("y".to_string(), json_num(round2(self.y)));
        m.insert("w".to_string(), json_num(round2(self.w.max(0.0))));
        m.insert("h".to_string(), json_num(round2(self.h.max(0.0))));
        if let Some(rot) = self.rotation
            && rot != 0.0
        {
            m.insert("rotation".to_string(), json_num(round2(rot)));
        }
        if let Some(op) = self.opacity
            && op != 1.0
        {
            m.insert("opacity".to_string(), json_num(round2(op)));
        }
        if self.locked == Some(true) {
            m.insert("locked".to_string(), Value::Bool(true));
        }
        if let Some(ref sz) = self.sizing
            && (sz.w.is_some() || sz.h.is_some())
        {
            m.insert(
                "sizing".to_string(),
                serde_json::to_value(sz).map_err(serde::ser::Error::custom)?,
            );
        }
        if self.absolute == Some(true) {
            m.insert("absolute".to_string(), Value::Bool(true));
        }
        if let Some(ref con) = self.constraints
            && (con.h.is_some() || con.v.is_some())
        {
            m.insert(
                "constraints".to_string(),
                serde_json::to_value(con).map_err(serde::ser::Error::custom)?,
            );
        }

        match self.node_type {
            DesignNodeType::Frame | DesignNodeType::Component => {
                if let Some(ref fill) = self.fill {
                    m.insert(
                        "fill".to_string(),
                        serde_json::to_value(fill).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(ref stroke) = self.stroke {
                    m.insert("stroke".to_string(), Value::String(upper_hex(stroke)));
                }
                if let Some(sw) = self.stroke_width {
                    m.insert("stroke_width".to_string(), json_num(round2(sw)));
                }
                if let Some(ref dash) = self.dash {
                    m.insert("dash".to_string(), Value::String(dash.clone()));
                }
                let kids = self.children.as_deref().unwrap_or(&[]);
                m.insert(
                    "children".to_string(),
                    serde_json::to_value(kids).map_err(serde::ser::Error::custom)?,
                );
                if let Some(r) = self.radius {
                    m.insert("radius".to_string(), json_num(round2(r)));
                }
                if let Some(clip) = self.clip {
                    m.insert("clip".to_string(), Value::Bool(clip));
                }
                if let Some(mode) = self.mode {
                    m.insert(
                        "mode".to_string(),
                        serde_json::to_value(mode).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(ref al) = self.auto_layout {
                    m.insert(
                        "auto_layout".to_string(),
                        serde_json::to_value(al).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(ref preset) = self.preset {
                    m.insert("preset".to_string(), Value::String(preset.clone()));
                }
                if let Some(ref lt) = self.linked_tickets
                    && !lt.is_empty()
                {
                    m.insert(
                        "linked_tickets".to_string(),
                        serde_json::to_value(lt).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(ref lp) = self.linked_paths
                    && !lp.is_empty()
                {
                    m.insert(
                        "linked_paths".to_string(),
                        serde_json::to_value(lp).map_err(serde::ser::Error::custom)?,
                    );
                }
            }
            DesignNodeType::Group => {
                let kids = self.children.as_deref().unwrap_or(&[]);
                m.insert(
                    "children".to_string(),
                    serde_json::to_value(kids).map_err(serde::ser::Error::custom)?,
                );
            }
            DesignNodeType::Section => {
                if let Some(DesignPaint::Color(ref hex)) = self.fill {
                    m.insert("fill".to_string(), Value::String(upper_hex(hex)));
                }
                let kids = self.children.as_deref().unwrap_or(&[]);
                m.insert(
                    "children".to_string(),
                    serde_json::to_value(kids).map_err(serde::ser::Error::custom)?,
                );
            }
            DesignNodeType::Shape => {
                if let Some(ref fill) = self.fill {
                    m.insert(
                        "fill".to_string(),
                        serde_json::to_value(fill).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(ref stroke) = self.stroke {
                    m.insert("stroke".to_string(), Value::String(upper_hex(stroke)));
                }
                if let Some(sw) = self.stroke_width {
                    m.insert("stroke_width".to_string(), json_num(round2(sw)));
                }
                if let Some(ref dash) = self.dash {
                    m.insert("dash".to_string(), Value::String(dash.clone()));
                }
                m.insert(
                    "shape".to_string(),
                    Value::String(self.shape.clone().unwrap_or_else(|| "rect".to_string())),
                );
                if let Some(r) = self.radius {
                    m.insert("radius".to_string(), json_num(round2(r)));
                }
                if let Some(ref st) = self.shape_text {
                    m.insert(
                        "text".to_string(),
                        serde_json::to_value(st).map_err(serde::ser::Error::custom)?,
                    );
                }
            }
            DesignNodeType::Path => {
                if let Some(ref fill) = self.fill {
                    m.insert(
                        "fill".to_string(),
                        serde_json::to_value(fill).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(ref stroke) = self.stroke {
                    m.insert("stroke".to_string(), Value::String(upper_hex(stroke)));
                }
                if let Some(sw) = self.stroke_width {
                    m.insert("stroke_width".to_string(), json_num(round2(sw)));
                }
                if let Some(ref dash) = self.dash {
                    m.insert("dash".to_string(), Value::String(dash.clone()));
                }
                m.insert(
                    "d".to_string(),
                    Value::String(self.d.clone().unwrap_or_else(|| "M0 0 L10 10".to_string())),
                );
                if let Some(ref cap) = self.cap {
                    m.insert("cap".to_string(), Value::String(cap.clone()));
                }
                if let Some(ref join) = self.join {
                    m.insert("join".to_string(), Value::String(join.clone()));
                }
            }
            DesignNodeType::Text => {
                let default_paras = vec![DesignParagraph {
                    runs: vec![DesignRun {
                        text: String::new(),
                        size: 16.0,
                        weight: None,
                        bold: None,
                        italic: None,
                        underline: None,
                        strike: None,
                        color: None,
                        highlight: None,
                    }],
                    align: None,
                    bullet: None,
                    level: None,
                    space_before: None,
                    line_spacing: None,
                }];
                let paras = self.paragraphs.as_deref().unwrap_or(&default_paras);
                m.insert(
                    "paragraphs".to_string(),
                    serde_json::to_value(paras).map_err(serde::ser::Error::custom)?,
                );
                if let Some(ref valign) = self.valign {
                    m.insert("valign".to_string(), Value::String(valign.clone()));
                }
            }
            DesignNodeType::Image => {
                m.insert(
                    "asset".to_string(),
                    Value::String(self.asset.clone().unwrap_or_default()),
                );
                if let Some(ref fit) = self.fit {
                    m.insert("fit".to_string(), Value::String(fit.clone()));
                }
                if let Some(crop) = self.crop {
                    m.insert(
                        "crop".to_string(),
                        serde_json::to_value(crop).map_err(serde::ser::Error::custom)?,
                    );
                }
                if let Some(r) = self.radius {
                    m.insert("radius".to_string(), json_num(round2(r)));
                }
                if let Some(ref alt) = self.alt {
                    m.insert("alt".to_string(), Value::String(alt.clone()));
                }
            }
            DesignNodeType::Instance => {
                m.insert(
                    "component".to_string(),
                    Value::String(self.component.clone().unwrap_or_default()),
                );
                if let Some(ref ov) = self.overrides
                    && !ov.is_empty()
                {
                    m.insert(
                        "overrides".to_string(),
                        serde_json::to_value(ov).map_err(serde::ser::Error::custom)?,
                    );
                }
            }
            DesignNodeType::Sticky => {
                m.insert(
                    "text".to_string(),
                    Value::String(self.sticky_text.clone().unwrap_or_default()),
                );
                if let Some(ref sc) = self.sticky_color {
                    m.insert("color".to_string(), Value::String(sc.clone()));
                }
                if let Some(ref author) = self.author {
                    m.insert("author".to_string(), Value::String(author.clone()));
                }
            }
            DesignNodeType::Connector => {}
        }

        Value::Object(m).serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignPage {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default)]
    pub children: Vec<DesignNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignLink {
    pub id: String,
    pub from: String,
    pub to: String,
    pub trigger: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<i32>,
    pub transition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignToken {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DesignTokenModes {
    #[serde(default)]
    pub dark: BTreeMap<String, DesignToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<BTreeMap<String, DesignToken>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTokenSet {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub modes: DesignTokenModes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTokensRef {
    pub set: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub hash: String,
    pub synced_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignAsset {
    pub mime: String,
    pub w: i32,
    pub h: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignDocument {
    #[serde(default = "default_schema_version")]
    pub schema: i32,
    #[serde(default = "default_mode")]
    pub mode: DesignMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_ref: Option<DesignTokensRef>,
    #[serde(default)]
    pub token_sets: BTreeMap<String, DesignTokenSet>,
    #[serde(default)]
    pub assets: BTreeMap<String, DesignAsset>,
    #[serde(default)]
    pub pages: Vec<DesignPage>,
    #[serde(default)]
    pub links: Vec<DesignLink>,
}

fn default_schema_version() -> i32 {
    1
}

fn default_mode() -> DesignMode {
    DesignMode::Dark
}

/// Rounds to 2 decimal places, normalizing `-0.0` to `0.0`.
pub fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

/// Formats a float as a JSON number, emitting an integer when exact (matching Swift/JS).
pub fn json_num(v: f64) -> Value {
    if v.is_finite() && v.fract() == 0.0 && v >= (i64::MIN as f64) && v <= (i64::MAX as f64) {
        Value::from(v as i64)
    } else {
        Value::from(v)
    }
}

/// Uppercases valid 6-digit or 8-digit `#RRGGBB` / `#RRGGBBAA` hex colors; leaves other strings as-is.
pub fn upper_hex(s: &str) -> String {
    if s.starts_with('#')
        && (s.len() == 7 || s.len() == 9)
        && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        s.to_ascii_uppercase()
    } else {
        s.to_string()
    }
}

/// Parse a `DesignDocument` from JSON.
pub fn parse_document(json: &str) -> Result<DesignDocument, String> {
    serde_json::from_str(json).map_err(|e| e.to_string())
}

/// Encode a `DesignDocument` to canonical sorted-key JSON.
pub fn encode_canonical(doc: &DesignDocument) -> Result<String, String> {
    let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
    serde_json::to_string(&value).map_err(|e| e.to_string())
}

/// Generate a new random base32 ID with the given prefix (`{prefix}_{10 chars}`).
pub fn new_id(prefix: &str) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    static COUNTER: AtomicU64 = AtomicU64::new(1);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    if state == 0 {
        state = 0x2545_F491_4F6C_DD1D;
    }

    let mut out = String::with_capacity(prefix.len() + 11);
    out.push_str(prefix);
    out.push('_');
    for _ in 0..10 {
        // splitmix64 step
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        out.push(ALPHABET[(z & 31) as usize] as char);
    }
    out
}
