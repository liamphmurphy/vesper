//! Design Inspect codegen (exact port of `design-worker/lib/designs/inspect.ts`).
//!
//! Converts a settled design node into starter CSS, Tailwind HTML, or React TSX
//! alongside its spacing, deduplicated type styles, sorted token usage, and assets.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::layout::{DesignLayoutEngine, LINE_HEIGHT_FACTOR, STICKY_TEXT, sticky_color_hex};
use crate::router::Box2D;
use crate::schema::{
    DesignDocument, DesignMode, DesignNode, DesignNodeType, DesignPaint, DesignParagraph,
    DesignRun, DesignTokenSet, round2,
};
use crate::tokens;

/// At most this many nodes are written out as code.
pub const MAX_NODES: usize = 150;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct InspectError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectTarget {
    Css,
    Tailwind,
    React,
}

impl InspectTarget {
    pub fn parse(s: &str) -> Result<Self, InspectError> {
        match s {
            "css" => Ok(Self::Css),
            "tailwind" => Ok(Self::Tailwind),
            "react" => Ok(Self::React),
            _ => Err(InspectError(
                "target: use css, tailwind or react".to_string(),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Css => "css",
            Self::Tailwind => "tailwind",
            Self::React => "react",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InspectNodeSummary {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InspectSpacing {
    pub direction: String,
    pub gap: f64,
    pub padding: [f64; 4],
    pub align: String,
    pub justify: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TypeStyle {
    pub text: String,
    pub size: f64,
    pub weight: i32,
    pub italic: bool,
    pub line_height: f64,
    pub color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TokenUse {
    pub name: String,
    pub value: Option<String>,
    pub used_for: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InspectAsset {
    pub id: String,
    pub mime: String,
    pub w: i32,
    pub h: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Inspected {
    pub node: InspectNodeSummary,
    pub target: InspectTarget,
    pub mode: DesignMode,
    #[serde(rename = "box")]
    pub box_: Box2D,
    pub code: String,
    pub spacing: Option<InspectSpacing>,
    pub r#type: Vec<TypeStyle>,
    pub tokens: Vec<TokenUse>,
    pub assets: Vec<InspectAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Decl {
    pub p: String,
    pub v: String,
    pub token: Option<String>,
}

impl Decl {
    fn plain(p: impl Into<String>, v: impl Into<String>) -> Self {
        Self {
            p: p.into(),
            v: v.into(),
            token: None,
        }
    }

    fn key(&self) -> String {
        format!("{}:{}", self.p, self.v)
    }
}

#[derive(Debug, Clone)]
struct SpecRun {
    text: String,
    decls: Vec<Decl>,
}

#[derive(Debug, Clone)]
struct SpecPara {
    runs: Vec<SpecRun>,
}

#[derive(Debug, Clone)]
struct SpecOverride {
    text: Option<String>,
    visible: Option<bool>,
}

#[derive(Debug, Clone)]
struct SpecInstance {
    id: String,
    component: String,
    overrides: BTreeMap<String, SpecOverride>,
}

#[derive(Debug, Clone)]
struct SpecImg {
    asset: String,
    alt: String,
}

#[derive(Debug, Clone)]
struct Spec {
    id: String,
    name: String,
    node_type: String,
    decls: Vec<Decl>,
    children: Vec<Spec>,
    text: Option<Vec<SpecPara>>,
    instance: Option<SpecInstance>,
    img: Option<SpecImg>,
    note: Option<String>,
}

fn fmt_num(n: f64) -> String {
    let r = round2(n);
    if r.is_finite() && r.fract() == 0.0 && r >= (i64::MIN as f64) && r <= (i64::MAX as f64) {
        (r as i64).to_string()
    } else {
        r.to_string()
    }
}

fn px(n: f64) -> String {
    format!("{}px", fmt_num(n))
}

fn pascal(s: &str) -> String {
    let mut out = String::new();
    for word in s.split(|c: char| !c.is_ascii_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Node".to_string()
    } else {
        out
    }
}

fn camel(s: &str) -> String {
    let p = pascal(s);
    let mut chars = p.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(p.len());
            out.push(first.to_ascii_lowercase());
            out.push_str(chars.as_str());
            out
        }
        None => "node".to_string(),
    }
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in s.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "node".to_string()
    } else {
        out
    }
}

fn children_of(n: &DesignNode) -> &[DesignNode] {
    n.children.as_deref().unwrap_or(&[])
}

fn sizing_of(n: &DesignNode) -> (&str, &str) {
    let w = n
        .sizing
        .as_ref()
        .and_then(|s| s.w.as_deref())
        .unwrap_or("fixed");
    let h = n
        .sizing
        .as_ref()
        .and_then(|s| s.h.as_deref())
        .unwrap_or("fixed");
    (w, h)
}

fn auto_layout_of(n: &DesignNode) -> Option<InspectSpacing> {
    let al = n.auto_layout.as_ref()?;
    let p = al.padding.as_deref().unwrap_or(&[]);
    let padding = [
        p.first().copied().unwrap_or(0.0),
        p.get(1).copied().unwrap_or(0.0),
        p.get(2).copied().unwrap_or(0.0),
        p.get(3).copied().unwrap_or(0.0),
    ];
    Some(InspectSpacing {
        direction: al.direction.clone(),
        gap: al.gap.unwrap_or(0.0),
        padding,
        align: al.align.clone().unwrap_or_else(|| "start".to_string()),
        justify: al.justify.clone().unwrap_or_else(|| "start".to_string()),
    })
}

fn find_path<'a>(list: &'a [DesignNode], target_id: &str, trail: &mut Vec<&'a DesignNode>) -> bool {
    for n in list {
        trail.push(n);
        if n.id == target_id {
            return true;
        }
        if find_path(children_of(n), target_id, trail) {
            return true;
        }
        trail.pop();
    }
    false
}

fn find_node_in_list<'a>(list: &'a [DesignNode], id: &str) -> Option<&'a DesignNode> {
    for n in list {
        if n.id == id {
            return Some(n);
        }
        if let Some(found) = find_node_in_list(children_of(n), id) {
            return Some(found);
        }
    }
    None
}

fn find_node<'a>(design: &'a DesignDocument, id: &str) -> Option<&'a DesignNode> {
    for page in &design.pages {
        if let Some(found) = find_node_in_list(&page.children, id) {
            return Some(found);
        }
    }
    None
}

fn token_value_of(set: Option<&DesignTokenSet>, name: &str, mode: DesignMode) -> Option<String> {
    let set = set?;
    let tok = if mode == DesignMode::Light {
        set.modes
            .light
            .as_ref()
            .and_then(|l| l.get(name))
            .or_else(|| set.modes.dark.get(name))
    } else {
        set.modes.dark.get(name)
    };
    tok.filter(|t| t.kind == "color").map(|t| t.value.clone())
}

struct InspectCtx<'a> {
    design: &'a DesignDocument,
    lay: &'a DesignLayoutEngine<'a>,
    boxes: &'a BTreeMap<String, Box2D>,
    token_set: Option<&'a DesignTokenSet>,
    root_mode: DesignMode,
    tokens: BTreeMap<String, Vec<String>>,
    types: Vec<TypeStyle>,
    assets: Vec<InspectAsset>,
    asset_index: HashMap<String, usize>,
    count: usize,
    truncated: bool,
}

impl<'a> InspectCtx<'a> {
    fn color(&mut self, c: &str, use_label: &str) -> (String, Option<String>) {
        if let Some(name) = c.strip_prefix('$') {
            let uses = self.tokens.entry(name.to_string()).or_default();
            if !uses.iter().any(|u| u == use_label) {
                uses.push(use_label.to_string());
            }
            (format!("var(--{name})"), Some(name.to_string()))
        } else {
            (c.to_string(), None)
        }
    }

    fn color_decl(&mut self, prop: &str, c: &str, use_label: &str) -> Decl {
        let (v, token) = self.color(c, use_label);
        Decl {
            p: prop.to_string(),
            v,
            token,
        }
    }

    fn paint_decl(&mut self, paint: &DesignPaint, use_label: &str) -> Decl {
        match paint {
            DesignPaint::Color(c) => self.color_decl("background", c, use_label),
            DesignPaint::Gradient(g) => {
                let first = g.stops.first().map(String::as_str).unwrap_or("");
                let second = g
                    .stops
                    .get(1)
                    .or_else(|| g.stops.first())
                    .map(String::as_str)
                    .unwrap_or("");
                let (a, _) = self.color(first, use_label);
                let (b, _) = self.color(second, use_label);
                Decl::plain(
                    "background",
                    format!("linear-gradient({}deg, {a}, {b})", fmt_num(g.angle)),
                )
            }
        }
    }

    fn run_decls(&mut self, r: &DesignRun, use_label: &str) -> Vec<Decl> {
        let mut d = vec![
            Decl::plain("font-size", px(r.size)),
            Decl::plain("font-weight", r.effective_weight().to_string()),
        ];
        if r.italic == Some(true) {
            d.push(Decl::plain("font-style", "italic"));
        }
        let mut deco = Vec::new();
        if r.underline == Some(true) {
            deco.push("underline");
        }
        if r.strike == Some(true) {
            deco.push("line-through");
        }
        if !deco.is_empty() {
            d.push(Decl::plain("text-decoration", deco.join(" ")));
        }
        if let Some(ref c) = r.color
            && !c.is_empty()
        {
            d.push(self.color_decl("color", c, use_label));
        }
        if let Some(ref h) = r.highlight
            && !h.is_empty()
        {
            d.push(self.color_decl("background", h, &format!("{use_label} highlight")));
        }
        d
    }

    fn text_spec(
        &mut self,
        paragraphs: &[DesignParagraph],
        use_label: &str,
        decls: &mut Vec<Decl>,
        default_color: Option<&str>,
    ) -> Option<Vec<SpecPara>> {
        let first_para = paragraphs.first()?;
        let first_run = first_para.runs.first()?;
        let mut base = self.run_decls(first_run, use_label);
        if first_run.color.as_deref().unwrap_or("").is_empty()
            && let Some(dc) = default_color
        {
            base.push(Decl::plain("color", dc));
        }
        let ls = first_para.line_spacing.filter(|&v| v != 0.0).unwrap_or(1.0);
        decls.push(Decl::plain("font-family", "Inter, sans-serif"));
        decls.extend(base.iter().cloned());
        decls.push(Decl::plain("line-height", fmt_num(LINE_HEIGHT_FACTOR * ls)));
        if let Some(ref align) = first_para.align
            && !align.is_empty()
            && align != "left"
        {
            decls.push(Decl::plain("text-align", align.clone()));
        }

        let have: HashSet<String> = base.iter().map(Decl::key).collect();

        for p in paragraphs {
            let pls = p.line_spacing.filter(|&v| v != 0.0).unwrap_or(1.0);
            for r in &p.runs {
                let resolved = r
                    .color
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|c| self.color(c, use_label));
                let (color_str, token_name) = match resolved {
                    Some((v, Some(tok))) => {
                        let val = token_value_of(self.token_set, &tok, self.root_mode).unwrap_or(v);
                        (val, Some(tok))
                    }
                    Some((v, None)) => (v, None),
                    None => (default_color.unwrap_or("").to_string(), None),
                };
                let text = if r.text.chars().count() > 40 {
                    let mut s: String = r.text.chars().take(39).collect();
                    s.push('…');
                    s
                } else {
                    r.text.clone()
                };
                let ts = TypeStyle {
                    text,
                    size: r.size,
                    weight: r.effective_weight(),
                    italic: r.italic.unwrap_or(false),
                    line_height: round2(r.size * LINE_HEIGHT_FACTOR * pls),
                    color: color_str,
                    token: token_name,
                };
                let exists = self.types.iter().any(|t| {
                    t.size == ts.size
                        && t.weight == ts.weight
                        && t.italic == ts.italic
                        && t.color == ts.color
                        && t.token == ts.token
                });
                if !exists {
                    self.types.push(ts);
                }
            }
        }

        let mut out_paras = Vec::with_capacity(paragraphs.len());
        for p in paragraphs {
            let mut runs = Vec::with_capacity(p.runs.len());
            for r in &p.runs {
                let rd: Vec<Decl> = self
                    .run_decls(r, use_label)
                    .into_iter()
                    .filter(|d| !have.contains(&d.key()))
                    .collect();
                runs.push(SpecRun {
                    text: r.text.clone(),
                    decls: rd,
                });
            }
            out_paras.push(SpecPara { runs });
        }
        Some(out_paras)
    }

    fn build(
        &mut self,
        n: &DesignNode,
        parent: Option<&DesignNode>,
        node_mode: DesignMode,
    ) -> Option<Spec> {
        if n.visible == Some(false) || n.node_type == DesignNodeType::Connector {
            return None;
        }
        self.count += 1;
        if self.count > MAX_NODES {
            self.truncated = true;
            return None;
        }
        let instance_of = if n.node_type == DesignNodeType::Instance {
            Some(n)
        } else {
            None
        };
        let e = self.lay.expand(n);
        let m = e.mode.unwrap_or(node_mode);
        let name = n.name.clone().unwrap_or_else(|| {
            if instance_of.is_some() {
                "Instance".to_string()
            } else {
                n.node_type.as_str().to_string()
            }
        });
        let use_label = name.clone();
        let mut decls: Vec<Decl> = Vec::new();
        let b = self.boxes.get(&n.id).copied();
        let pb = parent.and_then(|p| self.boxes.get(&p.id).copied());
        let pal = parent.and_then(auto_layout_of);
        let (sz_w, sz_h) = sizing_of(&e);
        let absolute = parent.is_some() && (pal.is_none() || n.absolute.unwrap_or(false));

        if absolute && let (Some(b), Some(pb)) = (b, pb) {
            decls.push(Decl::plain("position", "absolute"));
            decls.push(Decl::plain("left", px(b.x - pb.x)));
            decls.push(Decl::plain("top", px(b.y - pb.y)));
        }

        let al = auto_layout_of(&e);

        let mut push_dim = |is_w: bool, s: &str| {
            let prop = if is_w { "width" } else { "height" };
            if s == "fill"
                && let Some(ref pal_ref) = pal
                && !absolute
            {
                let main = (pal_ref.direction == "horizontal") == is_w;
                if main {
                    decls.push(Decl::plain("flex", "1 1 0"));
                } else {
                    decls.push(Decl::plain("align-self", "stretch"));
                }
            } else if s == "hug" && (e.node_type == DesignNodeType::Text || al.is_some()) {
                // Sized by its content.
            } else if let Some(b) = b {
                decls.push(Decl::plain(prop, px(if is_w { b.w } else { b.h })));
            }
        };
        push_dim(true, sz_w);
        push_dim(false, sz_h);

        if let Some(ref al) = al {
            decls.push(Decl::plain("display", "flex"));
            decls.push(Decl::plain(
                "flex-direction",
                if al.direction == "horizontal" {
                    "row"
                } else {
                    "column"
                },
            ));
            if al.gap != 0.0 {
                decls.push(Decl::plain("gap", px(al.gap)));
            }
            if al.padding.iter().any(|&v| v != 0.0) {
                let pad_str = al
                    .padding
                    .iter()
                    .map(|&v| px(v))
                    .collect::<Vec<_>>()
                    .join(" ");
                decls.push(Decl::plain("padding", pad_str));
            }
            if al.align != "start" {
                decls.push(Decl::plain(
                    "align-items",
                    if al.align == "end" {
                        "flex-end"
                    } else {
                        "center"
                    },
                ));
            }
            if al.justify != "start" {
                decls.push(Decl::plain(
                    "justify-content",
                    if al.justify == "end" {
                        "flex-end"
                    } else {
                        al.justify.as_str()
                    },
                ));
            }
        }

        let mut spec_text: Option<Vec<SpecPara>> = None;
        let mut spec_note: Option<String> = None;
        let mut spec_img: Option<SpecImg> = None;

        if e.node_type == DesignNodeType::Sticky {
            let color_name = e.sticky_color.as_deref().unwrap_or("yellow");
            decls.push(Decl::plain("background", sticky_color_hex(color_name)));
            decls.push(Decl::plain("padding", "12px"));
            decls.push(Decl::plain("color", STICKY_TEXT));
            spec_text = Some(vec![SpecPara {
                runs: vec![SpecRun {
                    text: e.sticky_text.clone().unwrap_or_default(),
                    decls: Vec::new(),
                }],
            }]);
        } else if !matches!(
            e.node_type,
            DesignNodeType::Text | DesignNodeType::Image | DesignNodeType::Group
        ) {
            if let Some(ref fill) = e.fill
                && e.node_type != DesignNodeType::Path
            {
                decls.push(self.paint_decl(fill, &format!("{use_label} fill")));
            }
            if let Some(ref stroke) = e.stroke
                && !stroke.is_empty()
            {
                decls.push(Decl::plain(
                    "border-width",
                    px(e.stroke_width.unwrap_or(1.0)),
                ));
                let style = match e.dash.as_deref() {
                    Some(d) if !d.is_empty() && d != "solid" => {
                        if d == "dot" {
                            "dotted"
                        } else {
                            "dashed"
                        }
                    }
                    _ => "solid",
                };
                decls.push(Decl::plain("border-style", style));
                decls.push(self.color_decl("border-color", stroke, &format!("{use_label} stroke")));
            }
        }

        if e.node_type == DesignNodeType::Shape && e.shape.as_deref() == Some("ellipse") {
            decls.push(Decl::plain("border-radius", "50%"));
        } else if e.node_type == DesignNodeType::Section {
            decls.push(Decl::plain("border-radius", "8px"));
        } else if let Some(r) = e.radius
            && r != 0.0
        {
            decls.push(Decl::plain("border-radius", px(r)));
        }

        if e.clip == Some(true) {
            decls.push(Decl::plain("overflow", "hidden"));
        }
        if let Some(op) = n.opacity
            && op < 1.0
        {
            decls.push(Decl::plain("opacity", op.to_string()));
        }
        if let Some(rot) = n.rotation
            && rot != 0.0
        {
            decls.push(Decl::plain("transform", format!("rotate({rot}deg)")));
        }

        let has_abs_child = children_of(&e).iter().any(|c| {
            c.node_type != DesignNodeType::Connector
                && (al.is_none() || c.absolute.unwrap_or(false))
        });
        if parent.is_none() && has_abs_child {
            decls.insert(0, Decl::plain("position", "relative"));
        } else if parent.is_some() && !absolute && has_abs_child {
            decls.push(Decl::plain("position", "relative"));
        }

        match e.node_type {
            DesignNodeType::Text => {
                if let Some(ref paras) = e.paragraphs {
                    spec_text = self.text_spec(paras, &use_label, &mut decls, None);
                }
            }
            DesignNodeType::Shape => {
                let sh = e.shape.as_deref().unwrap_or("rect");
                if !matches!(sh, "rect" | "roundRect" | "ellipse") {
                    spec_note = Some(format!("shape \"{sh}\": draw it as an SVG (Export → SVG)"));
                }
                if let Some(ref st) = e.shape_text
                    && !st.paragraphs.is_empty()
                {
                    spec_text = self.text_spec(&st.paragraphs, &use_label, &mut decls, None);
                    decls.push(Decl::plain("padding", "8px"));
                }
            }
            DesignNodeType::Path => {
                spec_note = Some("vector: use the SVG export for the path".to_string());
                if let Some(ref stroke) = e.stroke
                    && !stroke.is_empty()
                {
                    decls.push(self.color_decl("color", stroke, &format!("{use_label} stroke")));
                }
            }
            DesignNodeType::Image => {
                let fit = match e.fit.as_deref() {
                    Some("contain") => "contain",
                    Some("fill") => "fill",
                    _ => "cover",
                };
                decls.push(Decl::plain("object-fit", fit));
                let asset_id = e.asset.clone().unwrap_or_default();
                let asset_meta = self.design.assets.get(&asset_id);
                if let Some(a) = asset_meta {
                    let entry = InspectAsset {
                        id: asset_id.clone(),
                        mime: a.mime.clone(),
                        w: a.w,
                        h: a.h,
                        alt: a.alt.as_ref().filter(|s| !s.is_empty()).cloned(),
                    };
                    if let Some(&idx) = self.asset_index.get(&asset_id) {
                        if let Some(slot) = self.assets.get_mut(idx) {
                            *slot = entry;
                        }
                    } else {
                        self.asset_index.insert(asset_id.clone(), self.assets.len());
                        self.assets.push(entry);
                    }
                }
                let alt = e
                    .alt
                    .clone()
                    .or_else(|| asset_meta.and_then(|a| a.alt.clone()))
                    .unwrap_or_default();
                spec_img = Some(SpecImg {
                    asset: asset_id,
                    alt,
                });
                if let Some(crop) = e.crop
                    && (crop.l != 0.0 || crop.t != 0.0 || crop.r != 0.0 || crop.b != 0.0)
                {
                    spec_note = Some(format!(
                        "cropped to l {}, t {}, r {}, b {} of the image",
                        crop.l, crop.t, crop.r, crop.b
                    ));
                }
            }
            _ => {}
        }

        let spec_instance = instance_of.map(|inst| {
            let comp_id = inst.component.clone().unwrap_or_default();
            let main = find_node(self.design, &comp_id);
            let mut overrides = BTreeMap::new();
            if let Some(ref ovs) = inst.overrides {
                for (cid, o) in ovs {
                    if o.text.is_some() || o.visible == Some(false) {
                        overrides.insert(
                            cid.clone(),
                            SpecOverride {
                                text: o.text.clone(),
                                visible: o.visible,
                            },
                        );
                    }
                }
            }
            SpecInstance {
                id: comp_id,
                component: main
                    .and_then(|m| m.name.clone())
                    .unwrap_or_else(|| "Component".to_string()),
                overrides,
            }
        });

        let mut children = Vec::new();
        for c in children_of(&e) {
            if let Some(s) = self.build(c, Some(&e), m) {
                children.push(s);
            }
        }

        Some(Spec {
            id: n.id.clone(),
            name,
            node_type: n.node_type.as_str().to_string(),
            decls,
            children,
            text: spec_text,
            instance: spec_instance,
            img: spec_img,
            note: spec_note,
        })
    }
}

pub fn inspect(
    design: &DesignDocument,
    node_id: &str,
    target: InspectTarget,
) -> Result<Inspected, InspectError> {
    let mut lay = DesignLayoutEngine::new(design);

    let mut found_page = None;
    let mut path: Vec<&DesignNode> = Vec::new();
    for page in &design.pages {
        path.clear();
        if find_path(&page.children, node_id, &mut path) {
            found_page = Some(page);
            break;
        }
    }
    let Some(page) = found_page else {
        return Err(InspectError(format!("node: {node_id} isn't in the design")));
    };
    let Some(&node) = path.last() else {
        return Err(InspectError(format!("node: {node_id} isn't in the design")));
    };
    if node.node_type == DesignNodeType::Connector {
        return Err(InspectError(format!(
            "node: {node_id} is a connector; inspect the nodes it joins"
        )));
    }

    let mut mode = design.mode;
    for a in &path {
        if let Some(m) = a.mode {
            mode = m;
        }
    }

    let laid = lay.layout_page(page);
    let Some(&root_box) = laid.boxes.get(&node.id) else {
        return Err(InspectError(format!(
            "node: {node_id} isn't drawn (it's hidden or inside a hidden node)"
        )));
    };

    let token_set = design
        .tokens_ref
        .as_ref()
        .and_then(|r| design.token_sets.get(&r.set));

    let mut ctx = InspectCtx {
        design,
        lay: &lay,
        boxes: &laid.boxes,
        token_set,
        root_mode: mode,
        tokens: BTreeMap::new(),
        types: Vec::new(),
        assets: Vec::new(),
        asset_index: HashMap::new(),
        count: 0,
        truncated: false,
    };

    let Some(root) = ctx.build(node, None, mode) else {
        return Err(InspectError(format!(
            "node: {node_id} isn't drawn (it's hidden or inside a hidden node)"
        )));
    };

    // Components used inside, written once after the code (React only).
    // Keyed by component id; nested instances inside a main are collected too.
    let mut comps: Vec<(String, Spec)> = Vec::new();
    let mut seen_comps: HashSet<String> = HashSet::new();
    if target == InspectTarget::React {
        fn collect(
            s: &Spec,
            ctx: &mut InspectCtx<'_>,
            mode: DesignMode,
            comps: &mut Vec<(String, Spec)>,
            seen: &mut HashSet<String>,
        ) {
            for c in &s.children {
                collect(c, ctx, mode, comps, seen);
            }
            if let Some(ref inst) = s.instance
                && !seen.contains(&inst.id)
                && let Some(main) = find_node(ctx.design, &inst.id)
            {
                ctx.count = 0;
                if let Some(ms) = ctx.build(main, None, mode) {
                    seen.insert(inst.id.clone());
                    let id = inst.id.clone();
                    comps.push((id, ms.clone()));
                    collect(&ms, ctx, mode, comps, seen);
                }
            }
        }
        collect(&root, &mut ctx, mode, &mut comps, &mut seen_comps);
    }

    let code = match target {
        InspectTarget::Css => to_css(&root),
        InspectTarget::Tailwind => to_html(&root, 0),
        InspectTarget::React => to_react(&root, &comps),
    };

    let spacing = auto_layout_of(&lay.expand(node));
    let tokens_out: Vec<TokenUse> = ctx
        .tokens
        .into_iter()
        .map(|(name, used_for)| TokenUse {
            value: token_value_of(token_set, &name, mode),
            name,
            used_for,
        })
        .collect();

    Ok(Inspected {
        node: InspectNodeSummary {
            id: node.id.clone(),
            name: node
                .name
                .clone()
                .unwrap_or_else(|| node.node_type.as_str().to_string()),
            node_type: node.node_type.as_str().to_string(),
        },
        target,
        mode,
        box_: Box2D::new(
            round2(root_box.x),
            round2(root_box.y),
            round2(root_box.w),
            round2(root_box.h),
        ),
        code,
        spacing,
        r#type: ctx.types,
        tokens: tokens_out,
        assets: ctx.assets,
        truncated: if ctx.truncated { Some(true) } else { None },
    })
}

// ---------- CSS ----------

fn to_css(root: &Spec) -> String {
    let mut used: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();

    fn cls(s: &Spec, prefix: Option<&str>, used: &mut HashSet<String>) -> String {
        let base = slug(&s.name);
        let mut c = match prefix {
            Some(p) => format!("{p}__{base}"),
            None => base.clone(),
        };
        let mut i = 2usize;
        while used.contains(&c) {
            c = match prefix {
                Some(p) => format!("{p}__{base}-{i}"),
                None => format!("{base}-{i}"),
            };
            i += 1;
        }
        used.insert(c.clone());
        c
    }

    fn push_rule(out: &mut Vec<String>, sel: &str, decls: &[Decl], raw: Option<&str>) {
        if decls.is_empty() && raw.is_none() {
            return;
        }
        let mut buf = format!(".{sel} {{");
        if let Some(r) = raw {
            let note = r.replace("*/", "* /");
            buf.push_str(&format!("\n  /* {note} */"));
        }
        for d in decls {
            buf.push_str(&format!("\n  {}: {};", d.p, d.v));
        }
        buf.push_str("\n}");
        out.push(buf);
    }

    fn walk(s: &Spec, prefix: Option<&str>, used: &mut HashSet<String>, out: &mut Vec<String>) {
        let c = cls(s, prefix, used);
        let raw_note = match (&s.instance, &s.note) {
            (Some(inst), Some(note)) => {
                Some(format!("instance of {}; {note}", pascal(&inst.component)))
            }
            (Some(inst), None) => Some(format!("instance of {}", pascal(&inst.component))),
            (None, Some(note)) => Some(note.clone()),
            (None, None) => None,
        };
        push_rule(out, &c, &s.decls, raw_note.as_deref());
        if let Some(ref paras) = s.text {
            for (pi, p) in paras.iter().enumerate() {
                for (ri, r) in p.runs.iter().enumerate() {
                    if !r.decls.is_empty() {
                        let snippet: String = r.text.trim().chars().take(30).collect();
                        let sel = format!("{c} .run-{}-{}", pi + 1, ri + 1);
                        let raw = format!("\"{snippet}\"");
                        push_rule(out, &sel, &r.decls, Some(&raw));
                    }
                }
            }
        }
        let child_prefix = prefix.unwrap_or(&c);
        for k in &s.children {
            walk(k, Some(child_prefix), used, out);
        }
    }

    walk(root, None, &mut used, &mut out);
    let mut res = out.join("\n\n");
    res.push('\n');
    res
}

// ---------- Tailwind ----------

fn scale(v: &str) -> String {
    if let Some(num_str) = v.strip_suffix("px")
        && let Ok(n) = num_str.parse::<f64>()
    {
        let q = n / 4.0;
        if q.is_finite() && q.fract() == 0.0 {
            return (q as i64).to_string();
        }
    }
    format!("[{v}]")
}

fn arb(v: &str) -> String {
    format!("[{}]", v.replace(' ', "_"))
}

fn color_class(prefix: &str, d: &Decl) -> String {
    if let Some(ref token) = d.token {
        if let Some(tw) = tokens::tailwind_name(token) {
            return format!("{prefix}-{tw}");
        }
        return format!("{prefix}-[var(--{token})]");
    }
    format!("{prefix}-{}", arb(&d.v))
}

fn pad_classes(v: &str) -> Vec<String> {
    let parts: Vec<&str> = v.split(' ').collect();
    let (t, r, b, l) = match parts.as_slice() {
        [one] => (*one, *one, *one, *one),
        [t, r, b, l] => (*t, *r, *b, *l),
        _ => {
            let first = parts.first().copied().unwrap_or("0px");
            (
                first,
                parts.get(1).copied().unwrap_or(first),
                parts.get(2).copied().unwrap_or(first),
                parts.get(3).copied().unwrap_or(first),
            )
        }
    };
    if t == r && r == b && b == l {
        vec![format!("p-{}", scale(t))]
    } else if t == b && l == r {
        vec![format!("px-{}", scale(l)), format!("py-{}", scale(t))]
    } else {
        vec![
            format!("pt-{}", scale(t)),
            format!("pr-{}", scale(r)),
            format!("pb-{}", scale(b)),
            format!("pl-{}", scale(l)),
        ]
    }
}

pub fn tailwind(decls: &[Decl]) -> Vec<String> {
    let mut out = Vec::new();
    for d in decls {
        match d.p.as_str() {
            "width" => out.push(format!("w-{}", arb(&d.v))),
            "height" => out.push(format!("h-{}", arb(&d.v))),
            "flex" => out.push("flex-1".to_string()),
            "align-self" => out.push("self-stretch".to_string()),
            "position" => out.push(d.v.clone()),
            "left" => out.push(format!("left-{}", arb(&d.v))),
            "top" => out.push(format!("top-{}", arb(&d.v))),
            "display" => out.push("flex".to_string()),
            "flex-direction" => {
                out.push(if d.v == "row" { "flex-row" } else { "flex-col" }.to_string())
            }
            "gap" => out.push(format!("gap-{}", scale(&d.v))),
            "padding" => out.extend(pad_classes(&d.v)),
            "align-items" => out.push(
                if d.v == "center" {
                    "items-center"
                } else {
                    "items-end"
                }
                .to_string(),
            ),
            "justify-content" => out.push(
                match d.v.as_str() {
                    "center" => "justify-center",
                    "flex-end" => "justify-end",
                    _ => "justify-between",
                }
                .to_string(),
            ),
            "background" => out.push(color_class("bg", d)),
            "border-width" => out.push(if d.v == "1px" {
                "border".to_string()
            } else {
                format!("border-{}", arb(&d.v))
            }),
            "border-style" => {
                if d.v != "solid" {
                    out.push(format!("border-{}", d.v));
                }
            }
            "border-color" => out.push(color_class("border", d)),
            "border-radius" => out.push(if d.v == "50%" {
                "rounded-full".to_string()
            } else {
                format!("rounded-{}", arb(&d.v))
            }),
            "overflow" => out.push("overflow-hidden".to_string()),
            "opacity" => out.push(format!("opacity-{}", arb(&d.v))),
            "transform" => {
                let inner =
                    d.v.strip_prefix("rotate(")
                        .and_then(|s| s.strip_suffix(')'))
                        .unwrap_or(&d.v);
                out.push(format!("rotate-{}", arb(inner)));
            }
            "color" => out.push(color_class("text", d)),
            "font-size" => out.push(format!("text-{}", arb(&d.v))),
            "font-weight" => out.push(match d.v.as_str() {
                "400" => "font-normal".to_string(),
                "500" => "font-medium".to_string(),
                "600" => "font-semibold".to_string(),
                "700" => "font-bold".to_string(),
                _ => format!("font-{}", arb(&d.v)),
            }),
            "font-style" => out.push("italic".to_string()),
            "text-decoration" => out.extend(d.v.split(' ').map(str::to_string)),
            "line-height" => out.push(format!("leading-{}", arb(&d.v))),
            "text-align" => out.push(format!("text-{}", d.v)),
            "object-fit" => out.push(format!("object-{}", d.v)),
            "font-family" => out.push("font-sans".to_string()),
            _ => out.push(format!("[{}:{}]", d.p, d.v.replace(' ', "_"))),
        }
    }
    out
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn esc_jsx(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '{' | '}' | '<' | '>' => {
                out.push_str("{\"");
                out.push(ch);
                out.push_str("\"}");
            }
            _ => out.push(ch),
        }
    }
    out
}

fn text_markup(s: &Spec, react: bool) -> String {
    let attr = if react { "className" } else { "class" };
    let sep = if react { "<br />" } else { "<br>" };
    let paras = s.text.as_deref().unwrap_or(&[]);
    paras
        .iter()
        .map(|p| {
            p.runs
                .iter()
                .map(|r| {
                    let escaped = if react {
                        esc_jsx(&r.text)
                    } else {
                        esc_html(&r.text)
                    };
                    if r.decls.is_empty() {
                        escaped
                    } else {
                        let cls = tailwind(&r.decls).join(" ");
                        format!("<span {attr}=\"{cls}\">{escaped}</span>")
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(sep)
}

fn element<F>(s: &Spec, depth: usize, react: bool, inner: &F) -> String
where
    F: Fn(&Spec, usize) -> String,
{
    let pad = "  ".repeat(depth);
    let attr = if react { "className" } else { "class" };
    let classes = tailwind(&s.decls).join(" ");
    let note = match &s.note {
        Some(n) if react => format!("{pad}{{/* {n} */}}\n"),
        Some(n) => format!("{pad}<!-- {n} -->\n"),
        None => String::new(),
    };
    if let Some(ref img) = s.img {
        let src = if react {
            format!("src={{assets.{}}}", img.asset)
        } else {
            format!("src=\"{}.png\"", img.asset)
        };
        let alt = img.alt.replace('"', "&quot;");
        let close = if react { " />" } else { ">" };
        return format!("{note}{pad}<img {attr}=\"{classes}\" {src} alt=\"{alt}\"{close}");
    }
    if s.text.is_some() && s.children.is_empty() {
        let tag = if s.node_type == "text" { "p" } else { "div" };
        let body = text_markup(s, react);
        return format!("{note}{pad}<{tag} {attr}=\"{classes}\">{body}</{tag}>");
    }
    if s.children.is_empty() {
        let close = if react { " />" } else { "></div>" };
        return format!("{note}{pad}<div {attr}=\"{classes}\"{close}");
    }
    let kids = s
        .children
        .iter()
        .map(|c| inner(c, depth + 1))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{note}{pad}<div {attr}=\"{classes}\">\n{kids}\n{pad}</div>")
}

fn to_html(s: &Spec, depth: usize) -> String {
    let pad = "  ".repeat(depth);
    let head = match &s.instance {
        Some(inst) => format!("{pad}<!-- {} -->\n", pascal(&inst.component)),
        None => String::new(),
    };
    format!("{head}{}", element(s, depth, false, &to_html))
}

// ---------- React ----------

const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "let",
    "static",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "await",
    "assets",
    "className",
    "key",
    "ref",
    "children",
];

fn ident(name: &str, used: &mut HashSet<String>) -> String {
    let mut p = camel(name);
    let starts_digit = p.as_bytes().first().is_some_and(u8::is_ascii_digit);
    if starts_digit || RESERVED.contains(&p.as_str()) {
        p.push_str("Text");
        if starts_digit {
            p.insert(0, 't');
        }
    }
    let mut out = p.clone();
    let mut i = 2usize;
    while used.contains(&out) {
        out = format!("{p}{i}");
        i += 1;
    }
    used.insert(out.clone());
    out
}

struct CompInfo<'a> {
    name: String,
    spec: &'a Spec,
    text_order: Vec<(String, String)>,
    text_map: HashMap<String, String>,
    show_order: Vec<(String, String)>,
    show_map: HashMap<String, String>,
    defaults: HashMap<String, String>,
}

fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn replace_placeholders(rendered: &str) -> String {
    let mut out = String::with_capacity(rendered.len());
    let bytes = rendered.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0 {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'$')
            {
                end += 1;
            }
            if end > start && end < bytes.len() && bytes[end] == 0 {
                out.push('{');
                out.push_str(&rendered[start..end]);
                out.push('}');
                i = end + 1;
                continue;
            }
        }
        if let Some(ch) = rendered[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn replace_first_class_name(code: &str) -> String {
    let needle = "className=\"";
    let Some(start) = code.find(needle) else {
        return code.to_string();
    };
    let val_start = start + needle.len();
    let Some(rel_end) = code[val_start..].find('"') else {
        return code.to_string();
    };
    let val_end = val_start + rel_end;
    let existing = &code[val_start..val_end];
    let mut out = String::with_capacity(code.len() + 20);
    out.push_str(&code[..start]);
    out.push_str("className={`");
    out.push_str(existing);
    out.push_str(" ${className}`}");
    out.push_str(&code[val_end + 1..]);
    out
}

fn to_react(root: &Spec, comps: &[(String, Spec)]) -> String {
    fn uses_assets(s: &Spec) -> bool {
        s.img.is_some() || s.children.iter().any(uses_assets)
    }

    fn walk_spec<'a>(s: &'a Spec, f: &mut impl FnMut(&'a Spec)) {
        f(s);
        for c in &s.children {
            walk_spec(c, f);
        }
    }

    // Every instance's hidden layers become show props on its component.
    let mut hidden_ids: HashMap<String, HashSet<String>> = HashMap::new();
    let mut note_hidden = |s: &Spec| {
        walk_spec(s, &mut |x| {
            if let Some(ref inst) = x.instance {
                for (cid, o) in &inst.overrides {
                    if o.visible == Some(false) {
                        hidden_ids
                            .entry(inst.id.clone())
                            .or_default()
                            .insert(cid.clone());
                    }
                }
            }
        });
    };
    note_hidden(root);
    for (_, spec) in comps {
        note_hidden(spec);
    }

    // Component names, props per text layer (defaulting to the main's text) and show props.
    let mut names: HashSet<String> = HashSet::new();
    let mut info_order: Vec<String> = Vec::with_capacity(comps.len());
    let mut info_map: HashMap<String, CompInfo<'_>> = HashMap::new();

    for (cid, spec) in comps {
        let base_name = pascal(&spec.name);
        let mut name = base_name.clone();
        let mut i = 2usize;
        while names.contains(&name) {
            name = format!("{base_name}{i}");
            i += 1;
        }
        names.insert(name.clone());

        let mut used: HashSet<String> = HashSet::new();
        let mut text_order = Vec::new();
        let mut text_map = HashMap::new();
        let mut show_order = Vec::new();
        let mut show_map = HashMap::new();
        let mut defaults = HashMap::new();
        let hidden_for_comp = hidden_ids.get(cid);

        let root_ptr: *const Spec = spec;
        walk_spec(spec, &mut |x| {
            if std::ptr::eq(x, root_ptr) {
                return;
            }
            if x.node_type == "text"
                && let Some(ref paras) = x.text
            {
                let prop = ident(&x.name, &mut used);
                let def = paras
                    .iter()
                    .map(|p| p.runs.iter().map(|r| r.text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                text_order.push((x.id.clone(), prop.clone()));
                text_map.insert(x.id.clone(), prop);
                defaults.insert(x.id.clone(), def);
            }
            if hidden_for_comp.is_some_and(|set| set.contains(&x.id)) {
                let prop = ident(&format!("show {}", x.name), &mut used);
                show_order.push((x.id.clone(), prop.clone()));
                show_map.insert(x.id.clone(), prop);
            }
        });

        info_order.push(cid.clone());
        info_map.insert(
            cid.clone(),
            CompInfo {
                name,
                spec,
                text_order,
                text_map,
                show_order,
                show_map,
                defaults,
            },
        );
    }

    fn jsx(s: &Spec, depth: usize, info_map: &HashMap<String, CompInfo<'_>>) -> String {
        if let Some(ref inst) = s.instance {
            let pad = "  ".repeat(depth);
            let c = info_map.get(&inst.id);
            let mut props: Vec<String> = Vec::new();
            for (id, o) in &inst.overrides {
                if let Some(ref txt) = o.text
                    && let Some(t) = c.and_then(|ci| ci.text_map.get(id))
                {
                    props.push(format!("{t}={{{}}}", json_string(txt)));
                }
                if o.visible == Some(false)
                    && let Some(v) = c.and_then(|ci| ci.show_map.get(id))
                {
                    props.push(format!("{v}={{false}}"));
                }
            }
            let layout_decls: Vec<Decl> = s
                .decls
                .iter()
                .filter(|d| {
                    matches!(
                        d.p.as_str(),
                        "flex" | "align-self" | "position" | "left" | "top" | "width"
                    )
                })
                .cloned()
                .collect();
            let layout = tailwind(&layout_decls).join(" ");
            if !layout.is_empty() {
                props.push(format!("className=\"{layout}\""));
            }
            let comp_name = c
                .map(|ci| ci.name.clone())
                .unwrap_or_else(|| pascal(&inst.component));
            let props_str = if props.is_empty() {
                String::new()
            } else {
                format!(" {}", props.join(" "))
            };
            return format!("{pad}<{comp_name}{props_str} />");
        }
        element(s, depth, true, &|child, d| jsx(child, d, info_map))
    }

    let mut parts: Vec<String> = Vec::new();
    if root.instance.is_none() {
        let params = if uses_assets(root) {
            "{ assets }: { assets: Record<string, string> }"
        } else {
            ""
        };
        let body = jsx(root, 2, &info_map);
        parts.push(format!(
            "export function {}({params}) {{\n  return (\n{body}\n  );\n}}",
            pascal(&root.name)
        ));
    }

    for cid in &info_order {
        let Some(c) = info_map.get(cid) else {
            continue;
        };

        fn render_comp(
            s: &Spec,
            depth: usize,
            c: &CompInfo<'_>,
            info_map: &HashMap<String, CompInfo<'_>>,
        ) -> String {
            let own_owned;
            let own: &Spec = if let Some(p) = c.text_map.get(&s.id)
                && s.text.is_some()
            {
                let mut cloned = s.clone();
                cloned.text = Some(vec![SpecPara {
                    runs: vec![SpecRun {
                        text: format!("\u{0000}{p}\u{0000}"),
                        decls: Vec::new(),
                    }],
                }]);
                own_owned = cloned;
                &own_owned
            } else {
                s
            };

            let inner = if s.instance.is_some() {
                jsx(own, depth, info_map)
            } else {
                element(own, depth, true, &|child, d| {
                    render_comp(child, d, c, info_map)
                })
            };

            let Some(v) = c.show_map.get(&s.id) else {
                return inner;
            };
            let pad = "  ".repeat(depth);
            let indented = inner
                .split('\n')
                .map(|l| format!("  {l}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!("{pad}{{{v} && (\n{indented}\n{pad})}}")
        }

        let rendered = element(c.spec, 2, true, &|child, d| {
            render_comp(child, d, c, &info_map)
        });
        let mut props: Vec<String> = Vec::new();
        for (id, p) in &c.text_order {
            let def = c.defaults.get(id).map(String::as_str).unwrap_or("");
            props.push(format!("{p} = {}", json_string(def)));
        }
        for (_, v) in &c.show_order {
            props.push(format!("{v} = true"));
        }
        props.push("className = \"\"".to_string());

        let with_props = replace_placeholders(&rendered);
        let code = replace_first_class_name(&with_props);
        parts.push(format!(
            "export function {}({{ {} }}) {{\n  return (\n{code}\n  );\n}}",
            c.name,
            props.join(", ")
        ));
    }

    if root.instance.is_some() {
        let usage = jsx(root, 0, &info_map);
        parts.push(format!("// This instance:\n// {}", usage.trim()));
    }

    let mut out = parts.join("\n\n");
    out.push('\n');
    out
}
