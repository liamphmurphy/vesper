//! Slide display-list layout engine, review diff / 3-way merge, and PPTX OpenXML builder.
//!
//! Parity with `web/lib/slides/layout.ts`, `review.ts`, and
//! `macos/Sources/VesperCore/Native/Slides/SlideLayoutAndLogic.swift`.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::geometry::{SlPathSeg, flatten, image_source, line_height, shape_geometry, text_frame};
use super::schema::{
    BULLET_INDENT, SLIDE_INSET, SlDash, SlError, SlFontSlot, SlFrame, SlResolvedPaint, SlShapeKind,
    SlSlide, SlTheme, SlThemeColorKey, Slide, SlideDeck, SlideElement, SlideFill, SlideRun,
    SlideTextBox, resolve_color, resolve_paint, slide_title, slot_of,
};

// MARK: - Display List Types

/// Rotation around a center point in degrees.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct SlRotation {
    pub deg: f64,
    pub cx: f64,
    pub cy: f64,
}

/// Pre-measured text width entry supplied by the native shell (e.g. CoreText) before layout.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlMeasuredWidth {
    pub text: String,
    pub slot: SlFontSlot,
    pub bold: bool,
    pub italic: bool,
    pub size: f64,
    pub width: f64,
}

/// Single drawing operation in a laid-out slide display list.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum SlDrawOp {
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        fill: Option<SlResolvedPaint>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        sw: f64,
        stroke_opacity: Option<f64>,
        dash: Vec<f64>,
        rot: Option<SlRotation>,
        el: Option<String>,
    },
    Ellipse {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        fill: Option<SlResolvedPaint>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        sw: f64,
        stroke_opacity: Option<f64>,
        dash: Vec<f64>,
        rot: Option<SlRotation>,
        el: String,
    },
    Path {
        segs: Vec<SlPathSeg>,
        frame: SlFrame,
        fill: Option<SlResolvedPaint>,
        fill_opacity: Option<f64>,
        stroke: Option<String>,
        sw: f64,
        stroke_opacity: Option<f64>,
        dash: Vec<f64>,
        rot: Option<SlRotation>,
        el: String,
    },
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        stroke: String,
        sw: f64,
        stroke_opacity: Option<f64>,
        dash: Vec<f64>,
        start_arrow: bool,
        end_arrow: bool,
        rot: Option<SlRotation>,
        el: String,
    },
    Image {
        asset: String,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        src: SlFrame,
        alt: String,
        opacity: Option<f64>,
        rot: Option<SlRotation>,
        el: String,
    },
    Highlight {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        fill: String,
        rot: Option<SlRotation>,
        el: String,
    },
    Text {
        x: f64,
        y: f64,
        text: String,
        slot: SlFontSlot,
        bold: bool,
        italic: bool,
        size: f64,
        color: String,
        underline: bool,
        strike: bool,
        w: f64,
        rot: Option<SlRotation>,
        el: String,
    },
}

/// Output of laying out a single text box.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlTextLayoutResult {
    pub ops: Vec<SlDrawOp>,
    pub overflow: bool,
    pub height: f64,
}

/// Output of laying out a full slide.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlLaidSlide {
    pub ops: Vec<SlDrawOp>,
    pub overflow: Vec<String>,
}

// MARK: - Text Measurement Cache & Portable Fallback

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MeasureKey {
    text: String,
    slot: SlFontSlot,
    bold: bool,
    italic: bool,
    size_bits: u64,
}

impl MeasureKey {
    fn new(text: &str, slot: SlFontSlot, bold: bool, italic: bool, size: f64) -> Self {
        Self {
            text: text.to_string(),
            slot,
            bold,
            italic,
            size_bits: size.to_bits(),
        }
    }
}

pub struct MeasureTable {
    map: HashMap<MeasureKey, f64>,
}

impl MeasureTable {
    pub fn from_entries(entries: &[SlMeasuredWidth]) -> Self {
        let mut map = HashMap::with_capacity(entries.len());
        for e in entries {
            let w = if e.width.is_finite() { e.width } else { 0.0 };
            map.insert(
                MeasureKey::new(&e.text, e.slot, e.bold, e.italic, e.size),
                w,
            );
        }
        Self { map }
    }

    pub fn measure(
        &self,
        text: &str,
        slot: SlFontSlot,
        bold: bool,
        italic: bool,
        size: f64,
    ) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let key = MeasureKey::new(text, slot, bold, italic, size);
        if let Some(&w) = self.map.get(&key) {
            return w;
        }
        // If every single character was measured (e.g. during character-wrap fallback), sum them.
        if text.chars().count() > 1 {
            let mut sum = 0.0;
            let mut all_hit = true;
            let mut buf = [0u8; 4];
            for ch in text.chars() {
                let s = ch.encode_utf8(&mut buf);
                if let Some(&cw) = self.map.get(&MeasureKey::new(s, slot, bold, italic, size)) {
                    sum += cw;
                } else {
                    all_hit = false;
                    break;
                }
            }
            if all_hit {
                return sum;
            }
        }
        estimate_text_width(text, slot, bold, italic, size)
    }
}

/// Calibrated fallback width estimator used in headless / Rust-only contexts when no platform
/// text measurements are supplied.
pub fn estimate_text_width(
    text: &str,
    slot: SlFontSlot,
    bold: bool,
    _italic: bool,
    size: f64,
) -> f64 {
    if text.is_empty() || !size.is_finite() || size <= 0.0 {
        return 0.0;
    }
    let safe_size = size.min(2000.0);
    let base_ratio = match slot {
        SlFontSlot::Sans => 0.54,
        SlFontSlot::Serif => 0.52,
        SlFontSlot::Mono => 0.60,
    };
    let bold_mul = if bold { 1.05 } else { 1.0 };
    let mut units = 0.0;
    for ch in text.chars() {
        let factor = match ch {
            ' ' => 0.52,
            'i' | 'l' | 'I' | '!' | '.' | ',' | ':' | ';' | '\'' | '|' => {
                if slot == SlFontSlot::Mono { 1.0 } else { 0.50 }
            }
            'm' | 'w' | 'M' | 'W' => {
                if slot == SlFontSlot::Mono {
                    1.0
                } else {
                    1.45
                }
            }
            _ => 1.0,
        };
        units += factor;
    }
    units * safe_size * base_ratio * bold_mul
}

// MARK: - Text & Slide Layout Engine

pub fn split_keeping_trailing_space(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if ch == ' ' {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn trim_trailing_spaces(s: &str) -> &str {
    s.trim_end_matches(' ')
}

pub fn layout_text(
    theme: &SlTheme,
    box_data: &SlideTextBox,
    frame: SlFrame,
    measure: &impl Fn(&str, SlFontSlot, bool, bool, f64) -> f64,
    el: &str,
    rot: Option<SlRotation>,
) -> SlTextLayoutResult {
    struct Piece {
        run: SlideRun,
        slot: SlFontSlot,
        text: String,
        x: f64,
    }
    struct Bullet {
        glyph: String,
        x: f64,
        run: SlideRun,
        slot: SlFontSlot,
    }
    struct Line {
        y: f64,
        lh: f64,
        max_size: f64,
        left: f64,
        pieces: Vec<Piece>,
        align: String,
        last: bool,
        bullet: Option<Bullet>,
    }

    let inner_w = (frame.w - 2.0 * SLIDE_INSET).max(1.0);
    let mut lines: Vec<Line> = Vec::new();
    let mut y = 0.0;
    let mut number: i64 = 0;

    for p in &box_data.paragraphs {
        let max_size = p
            .runs
            .iter()
            .map(|r| r.size)
            .fold(f64::NEG_INFINITY, f64::max);
        let max_size = if max_size.is_finite() { max_size } else { 44.0 };
        let lh = line_height(p);
        let level = p.level.unwrap_or(0);
        let left = if p.bullet.is_some() {
            BULLET_INDENT * (level + 1) as f64
        } else {
            0.0
        };
        number = if p.bullet.as_deref() == Some("number") {
            number + 1
        } else {
            0
        };
        y += p.space_before.unwrap_or(0.0);

        let mut tokens: Vec<(&SlideRun, SlFontSlot, String)> = Vec::new();
        for r in &p.runs {
            let slot = slot_of(theme, r.font.as_deref());
            for chunk in split_keeping_trailing_space(&r.text) {
                if !chunk.is_empty() {
                    tokens.push((r, slot, chunk));
                }
            }
        }

        let first_line_idx = lines.len();
        let mut cur: Vec<Piece> = Vec::new();
        let mut w = 0.0;
        let align = p.align.clone().unwrap_or_else(|| "left".into());

        let flush = |lines: &mut Vec<Line>, cur: &mut Vec<Piece>, w: &mut f64, y: &mut f64| {
            lines.push(Line {
                y: *y,
                lh,
                max_size,
                left,
                pieces: std::mem::take(cur),
                align: align.clone(),
                last: false,
                bullet: None,
            });
            *w = 0.0;
            *y += lh;
        };

        for (r, slot, text) in tokens {
            let bold = r.bold.unwrap_or(false);
            let italic = r.italic.unwrap_or(false);
            let tw = measure(&text, slot, bold, italic, r.size);
            let trimmed = measure(trim_trailing_spaces(&text), slot, bold, italic, r.size);
            if !cur.is_empty() && w + trimmed > inner_w - left {
                flush(&mut lines, &mut cur, &mut w, &mut y);
            }
            if cur.is_empty() && trimmed > inner_w - left {
                let mut chunk = String::new();
                for ch in text.chars() {
                    let mut cand = chunk.clone();
                    cand.push(ch);
                    if !chunk.is_empty()
                        && measure(&cand, slot, bold, italic, r.size) > inner_w - left
                    {
                        cur.push(Piece {
                            run: r.clone(),
                            slot,
                            text: std::mem::take(&mut chunk),
                            x: 0.0,
                        });
                        flush(&mut lines, &mut cur, &mut w, &mut y);
                    }
                    chunk.push(ch);
                }
                let cw = measure(&chunk, slot, bold, italic, r.size);
                cur.push(Piece {
                    run: r.clone(),
                    slot,
                    text: chunk,
                    x: 0.0,
                });
                w = cw;
                continue;
            }
            cur.push(Piece {
                run: r.clone(),
                slot,
                text,
                x: w,
            });
            w += tw;
        }
        flush(&mut lines, &mut cur, &mut w, &mut y);
        if let Some(last_line) = lines.last_mut() {
            last_line.last = true;
        }
        if let (Some(bullet), Some(first_run)) = (p.bullet.as_deref(), p.runs.first())
            && let Some(first_line) = lines.get_mut(first_line_idx)
        {
            first_line.bullet = Some(Bullet {
                glyph: if bullet == "number" {
                    format!("{number}.")
                } else {
                    "•".into()
                },
                x: BULLET_INDENT * level as f64,
                run: first_run.clone(),
                slot: slot_of(theme, first_run.font.as_deref()),
            });
        }
    }

    let height = y;
    let avail = frame.h - 2.0 * SLIDE_INSET;
    let shift = match box_data.valign.as_deref() {
        Some("middle") => (avail - height) / 2.0,
        Some("bottom") => avail - height,
        _ => 0.0,
    };

    let mut highlights: Vec<SlDrawOp> = Vec::new();
    let mut text_ops: Vec<SlDrawOp> = Vec::new();

    for l in &lines {
        let slot0 = l
            .pieces
            .first()
            .map(|p| p.slot)
            .or_else(|| l.bullet.as_ref().map(|b| b.slot))
            .unwrap_or(SlFontSlot::Sans);
        let (asc, desc) = slot0.metrics();
        let baseline = frame.y
            + SLIDE_INSET
            + shift
            + l.y
            + (l.lh - (asc + desc) * l.max_size) / 2.0
            + asc * l.max_size;
        let used = match l.pieces.last() {
            Some(last) => {
                last.x
                    + measure(
                        trim_trailing_spaces(&last.text),
                        last.slot,
                        last.run.bold.unwrap_or(false),
                        last.run.italic.unwrap_or(false),
                        last.run.size,
                    )
            }
            None => 0.0,
        };
        let room = inner_w - l.left - used;
        let dx = match l.align.as_str() {
            "center" => room / 2.0,
            "right" => room,
            _ => 0.0,
        };
        let gaps = if l.align == "justify" && !l.last && room > 0.0 && l.pieces.len() > 1 {
            l.pieces[..l.pieces.len() - 1]
                .iter()
                .filter(|pc| pc.text.ends_with(' '))
                .count()
        } else {
            0
        };
        let per = if gaps > 0 { room / gaps as f64 } else { 0.0 };

        let mut placed: Vec<(&Piece, f64, f64)> = Vec::new();
        let mut spread = 0.0;
        for pc in &l.pieces {
            let px = frame.x + SLIDE_INSET + l.left + dx + pc.x + spread;
            if per > 0.0 && pc.text.ends_with(' ') {
                spread += per;
            }
            if !pc.text.is_empty() {
                let pw = measure(
                    trim_trailing_spaces(&pc.text),
                    pc.slot,
                    pc.run.bold.unwrap_or(false),
                    pc.run.italic.unwrap_or(false),
                    pc.run.size,
                );
                placed.push((pc, px, pw));
            }
        }

        if let Some(b) = &l.bullet
            && l.pieces.iter().any(|pc| !pc.text.trim().is_empty())
        {
            text_ops.push(SlDrawOp::Text {
                x: frame.x + SLIDE_INSET + b.x,
                y: baseline,
                text: b.glyph.clone(),
                slot: b.slot,
                bold: false,
                italic: false,
                size: b.run.size,
                color: resolve_color(theme, b.run.color.as_deref(), SlThemeColorKey::Text),
                underline: false,
                strike: false,
                w: 0.0,
                rot,
                el: el.to_string(),
            });
        }

        for (idx, &(pc, px, pw)) in placed.iter().enumerate() {
            text_ops.push(SlDrawOp::Text {
                x: px,
                y: baseline,
                text: pc.text.clone(),
                slot: pc.slot,
                bold: pc.run.bold.unwrap_or(false),
                italic: pc.run.italic.unwrap_or(false),
                size: pc.run.size,
                color: resolve_color(theme, pc.run.color.as_deref(), SlThemeColorKey::Text),
                underline: pc.run.underline.unwrap_or(false),
                strike: pc.run.strike.unwrap_or(false),
                w: pw,
                rot,
                el: el.to_string(),
            });
            if let Some(hl) = pc.run.highlight.as_deref() {
                let fill = resolve_color(theme, Some(hl), SlThemeColorKey::Text);
                let end_x = if let Some(&(next_pc, next_x, _)) = placed.get(idx + 1) {
                    if let Some(nhl) = next_pc.run.highlight.as_deref() {
                        if resolve_color(theme, Some(nhl), SlThemeColorKey::Text) == fill {
                            next_x
                        } else {
                            px + pw
                        }
                    } else {
                        px + pw
                    }
                } else {
                    px + pw
                };
                let (p_asc, p_desc) = pc.slot.metrics();
                highlights.push(SlDrawOp::Highlight {
                    x: px,
                    y: baseline - p_asc * pc.run.size,
                    w: end_x - px,
                    h: (p_asc + p_desc) * pc.run.size,
                    fill,
                    rot,
                    el: el.to_string(),
                });
            }
        }
    }

    highlights.extend(text_ops);
    SlTextLayoutResult {
        ops: highlights,
        overflow: height > avail + 0.5,
        height,
    }
}

pub fn layout_slide(
    deck: &SlideDeck,
    slide: &Slide,
    measure: &impl Fn(&str, SlFontSlot, bool, bool, f64) -> f64,
) -> SlLaidSlide {
    let theme = &deck.theme;
    let mut ops = vec![SlDrawOp::Rect {
        x: 0.0,
        y: 0.0,
        w: deck.size.w,
        h: deck.size.h,
        r: 0.0,
        fill: Some(resolve_paint(
            theme,
            slide.background.as_ref().map(|b| &b.color),
            SlThemeColorKey::Background,
        )),
        fill_opacity: None,
        stroke: None,
        sw: 0.0,
        stroke_opacity: None,
        dash: Vec::new(),
        rot: None,
        el: None,
    }];
    let mut overflow_set = HashSet::<String>::new();
    let mut overflow_vec = Vec::<String>::new();

    let mut lay = |el: &SlideElement| {
        let f = el.frame();
        let rot = el
            .rotation()
            .filter(|&deg| deg != 0.0)
            .map(|deg| SlRotation {
                deg,
                cx: f.x + f.w / 2.0,
                cy: f.y + f.h / 2.0,
            });

        match el {
            SlideElement::Shape(s) => {
                let sw = s.stroke_width.unwrap_or(0.0);
                let fill = s
                    .fill
                    .as_ref()
                    .map(|fl| resolve_paint(theme, Some(fl), SlThemeColorKey::Text));
                let stroke = s
                    .stroke
                    .as_deref()
                    .map(|st| resolve_color(theme, Some(st), SlThemeColorKey::Text));
                let dash = s.dash.unwrap_or(SlDash::Solid).lengths(sw);
                if s.shape.is_preset() {
                    let g = shape_geometry(s.shape, f, s.radius.unwrap_or(24.0));
                    ops.push(SlDrawOp::Path {
                        segs: g.segs,
                        frame: f,
                        fill,
                        fill_opacity: s.fill_opacity,
                        stroke,
                        sw,
                        stroke_opacity: s.stroke_opacity,
                        dash,
                        rot,
                        el: s.id.clone(),
                    });
                } else if s.shape == SlShapeKind::Ellipse {
                    ops.push(SlDrawOp::Ellipse {
                        x: f.x,
                        y: f.y,
                        w: f.w,
                        h: f.h,
                        fill,
                        fill_opacity: s.fill_opacity,
                        stroke,
                        sw,
                        stroke_opacity: s.stroke_opacity,
                        dash,
                        rot,
                        el: s.id.clone(),
                    });
                } else {
                    let r = if s.shape == SlShapeKind::RoundRect {
                        s.radius
                            .unwrap_or(24.0)
                            .min(f.w.abs() / 2.0)
                            .min(f.h.abs() / 2.0)
                            .max(0.0)
                    } else {
                        0.0
                    };
                    ops.push(SlDrawOp::Rect {
                        x: f.x,
                        y: f.y,
                        w: f.w,
                        h: f.h,
                        r,
                        fill,
                        fill_opacity: s.fill_opacity,
                        stroke,
                        sw,
                        stroke_opacity: s.stroke_opacity,
                        dash,
                        rot,
                        el: Some(s.id.clone()),
                    });
                }
            }
            SlideElement::Line(l) => {
                ops.push(SlDrawOp::Line {
                    x1: f.x,
                    y1: f.y,
                    x2: f.x + f.w,
                    y2: f.y + f.h,
                    stroke: resolve_color(theme, Some(&l.stroke), SlThemeColorKey::Text),
                    sw: l.stroke_width,
                    stroke_opacity: l.stroke_opacity,
                    dash: l.dash.unwrap_or(SlDash::Solid).lengths(l.stroke_width),
                    start_arrow: l.start_arrow.unwrap_or(false),
                    end_arrow: l.end_arrow.unwrap_or(false),
                    rot,
                    el: l.id.clone(),
                });
            }
            SlideElement::Image(img) => {
                if let Some(asset) = deck.assets.get(&img.asset) {
                    ops.push(SlDrawOp::Image {
                        asset: img.asset.clone(),
                        x: f.x,
                        y: f.y,
                        w: f.w,
                        h: f.h,
                        src: image_source(img.frame, img.crop, asset.w, asset.h),
                        alt: img
                            .alt
                            .clone()
                            .or_else(|| asset.alt.clone())
                            .unwrap_or_default(),
                        opacity: img.opacity,
                        rot,
                        el: img.id.clone(),
                    });
                } else {
                    ops.push(SlDrawOp::Rect {
                        x: f.x,
                        y: f.y,
                        w: f.w,
                        h: f.h,
                        r: 0.0,
                        fill: Some(SlResolvedPaint::Solid {
                            color: "#E5E7EB".into(),
                        }),
                        fill_opacity: None,
                        stroke: None,
                        sw: 0.0,
                        stroke_opacity: None,
                        dash: Vec::new(),
                        rot,
                        el: Some(img.id.clone()),
                    });
                }
            }
            SlideElement::Text(_) | SlideElement::Group(_) => {}
        }

        if let Some(box_data) = el.text_box() {
            let res = layout_text(theme, &box_data, text_frame(el), measure, el.id(), rot);
            if res.overflow && overflow_set.insert(el.id().to_string()) {
                overflow_vec.push(el.id().to_string());
            }
            ops.extend(res.ops);
        }
    };

    for el in &slide.elements {
        if let SlideElement::Group(g) = el {
            for child in &g.elements {
                lay(child);
            }
        } else {
            lay(el);
        }
    }

    SlLaidSlide {
        ops,
        overflow: overflow_vec,
    }
}

// MARK: - Slides Review Diff & 3-Way Merge

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SlReviewChangeKind {
    Added,
    Removed,
    Moved,
    Modified,
    Theme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum SlReviewDecision {
    Pending,
    Accept,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SlReviewDecisionEntry {
    pub id: i64,
    pub decision: SlReviewDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SlReviewChange {
    pub id: i64,
    pub kind: SlReviewChangeKind,
    pub slide_id: Option<String>,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    pub position: i64,
    pub title: String,
    pub details: Vec<String>,
}

pub fn deck_changes(base: &SlideDeck, head: &SlideDeck) -> Result<Vec<SlReviewChange>, SlError> {
    let mut out = Vec::new();
    let mut next_id: i64 = 0;

    if base.theme != head.theme {
        let suffix = if base.theme.name == head.theme.name {
            " (colours or fonts changed)"
        } else {
            ""
        };
        out.push(SlReviewChange {
            id: next_id,
            kind: SlReviewChangeKind::Theme,
            slide_id: None,
            before_json: None,
            after_json: None,
            position: 0,
            title: "Theme".into(),
            details: vec![format!(
                "{} → {}{}",
                base.theme.name, head.theme.name, suffix
            )],
        });
        next_id += 1;
    }

    let mut base_by_id: HashMap<&str, &Slide> = HashMap::new();
    for s in &base.slides {
        base_by_id.insert(s.id.as_str(), s);
    }
    let head_ids: HashSet<&str> = head.slides.iter().map(|s| s.id.as_str()).collect();
    let base_order: Vec<&str> = base.slides.iter().map(|s| s.id.as_str()).collect();
    let head_order: Vec<&str> = head.slides.iter().map(|s| s.id.as_str()).collect();
    let moved = moved_ids(&base_order, &head_order);

    for (idx, s) in head.slides.iter().enumerate() {
        let Some(&old) = base_by_id.get(s.id.as_str()) else {
            out.push(SlReviewChange {
                id: next_id,
                kind: SlReviewChangeKind::Added,
                slide_id: Some(s.id.clone()),
                before_json: None,
                after_json: Some(serde_json::to_string(s).map_err(|e| SlError::InvalidJson {
                    message: e.to_string(),
                })?),
                position: idx as i64 + 1,
                title: slide_title(s),
                details: vec![format!("New {} slide", s.layout.label())],
            });
            next_id += 1;
            continue;
        };

        let diff = if old == s {
            Vec::new()
        } else {
            describe_slide_diff(old, s)
        };
        if !diff.is_empty() || moved.contains(s.id.as_str()) {
            let mut details = Vec::new();
            if moved.contains(s.id.as_str())
                && let Some(old_idx) = base.slides.iter().position(|b| b.id == s.id)
            {
                details.push(format!(
                    "Moved from position {} to {}",
                    old_idx + 1,
                    idx + 1
                ));
            }
            details.extend(diff.iter().cloned());
            out.push(SlReviewChange {
                id: next_id,
                kind: if diff.is_empty() {
                    SlReviewChangeKind::Moved
                } else {
                    SlReviewChangeKind::Modified
                },
                slide_id: Some(s.id.clone()),
                before_json: Some(serde_json::to_string(old).map_err(|e| {
                    SlError::InvalidJson {
                        message: e.to_string(),
                    }
                })?),
                after_json: Some(serde_json::to_string(s).map_err(|e| SlError::InvalidJson {
                    message: e.to_string(),
                })?),
                position: idx as i64 + 1,
                title: slide_title(s),
                details,
            });
            next_id += 1;
        }
    }

    for (idx, s) in base.slides.iter().enumerate() {
        if !head_ids.contains(s.id.as_str()) {
            out.push(SlReviewChange {
                id: next_id,
                kind: SlReviewChangeKind::Removed,
                slide_id: Some(s.id.clone()),
                before_json: Some(serde_json::to_string(s).map_err(|e| SlError::InvalidJson {
                    message: e.to_string(),
                })?),
                after_json: None,
                position: idx as i64 + 1,
                title: slide_title(s),
                details: vec!["Slide removed".into()],
            });
            next_id += 1;
        }
    }

    Ok(out)
}

pub fn resolve_deck(
    base: &SlideDeck,
    head: &SlideDeck,
    changes: &[SlReviewChange],
    decisions: &[SlReviewDecisionEntry],
) -> Result<SlideDeck, SlError> {
    let dec_map: HashMap<i64, SlReviewDecision> =
        decisions.iter().map(|d| (d.id, d.decision)).collect();
    let mut slides = head.slides.clone();
    let mut theme = head.theme.clone();
    let base_order: Vec<String> = base.slides.iter().map(|s| s.id.clone()).collect();

    for c in changes {
        if dec_map.get(&c.id) != Some(&SlReviewDecision::Reject) {
            continue;
        }
        match c.kind {
            SlReviewChangeKind::Theme => {
                theme = base.theme.clone();
            }
            SlReviewChangeKind::Added => {
                if let Some(sid) = c.slide_id.as_deref() {
                    slides.retain(|s| s.id != sid);
                }
            }
            SlReviewChangeKind::Removed => {
                if let Some(ref before_json) = c.before_json {
                    let before: Slide =
                        serde_json::from_str(before_json).map_err(|e| SlError::InvalidJson {
                            message: e.to_string(),
                        })?;
                    slides = place_after_predecessor(slides, before, &base_order);
                }
            }
            SlReviewChangeKind::Modified | SlReviewChangeKind::Moved => {
                if let Some(ref before_json) = c.before_json {
                    let before: Slide =
                        serde_json::from_str(before_json).map_err(|e| SlError::InvalidJson {
                            message: e.to_string(),
                        })?;
                    if let Some(sid) = c.slide_id.as_deref() {
                        for s in &mut slides {
                            if s.id == sid {
                                *s = before.clone();
                            }
                        }
                    }
                    if c.details.iter().any(|d| d.starts_with("Moved from")) {
                        slides = place_after_predecessor(slides, before, &base_order);
                    }
                }
            }
        }
    }

    if slides.is_empty()
        && let Some(first) = base.slides.first()
    {
        slides.push(first.clone());
    }

    let mut merged_assets = base.assets.clone();
    for (k, v) in &head.assets {
        merged_assets.insert(k.clone(), v.clone());
    }

    Ok(SlideDeck {
        schema: head.schema,
        size: head.size,
        theme,
        assets: merged_assets,
        slides,
    })
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlDeckReviewChange {
    pub id_raw: i64,
    pub kind: SlReviewChangeKind,
    pub slide_id: Option<String>,
    pub before: Option<SlSlide>,
    pub after: Option<SlSlide>,
    pub position_raw: i64,
    pub title: String,
    pub details: Vec<String>,
}

pub fn deck_changes_typed(base: &SlideDeck, head: &SlideDeck) -> Vec<SlDeckReviewChange> {
    let mut out = Vec::new();
    let mut next_id: i64 = 0;

    if base.theme != head.theme {
        let suffix = if base.theme.name == head.theme.name {
            " (colours or fonts changed)"
        } else {
            ""
        };
        out.push(SlDeckReviewChange {
            id_raw: next_id,
            kind: SlReviewChangeKind::Theme,
            slide_id: None,
            before: None,
            after: None,
            position_raw: 0,
            title: "Theme".into(),
            details: vec![format!(
                "{} → {}{}",
                base.theme.name, head.theme.name, suffix
            )],
        });
        next_id += 1;
    }

    let mut base_by_id: HashMap<&str, &Slide> = HashMap::new();
    for s in &base.slides {
        base_by_id.insert(s.id.as_str(), s);
    }
    let head_ids: HashSet<&str> = head.slides.iter().map(|s| s.id.as_str()).collect();
    let base_order: Vec<&str> = base.slides.iter().map(|s| s.id.as_str()).collect();
    let head_order: Vec<&str> = head.slides.iter().map(|s| s.id.as_str()).collect();
    let moved = moved_ids(&base_order, &head_order);

    for (idx, s) in head.slides.iter().enumerate() {
        let Some(&old) = base_by_id.get(s.id.as_str()) else {
            out.push(SlDeckReviewChange {
                id_raw: next_id,
                kind: SlReviewChangeKind::Added,
                slide_id: Some(s.id.clone()),
                before: None,
                after: Some(s.clone().into()),
                position_raw: idx as i64 + 1,
                title: slide_title(s),
                details: vec![format!("New {} slide", s.layout.label())],
            });
            next_id += 1;
            continue;
        };

        let diff = if old == s {
            Vec::new()
        } else {
            describe_slide_diff(old, s)
        };
        if !diff.is_empty() || moved.contains(s.id.as_str()) {
            let mut details = Vec::new();
            if moved.contains(s.id.as_str())
                && let Some(old_idx) = base.slides.iter().position(|b| b.id == s.id)
            {
                details.push(format!(
                    "Moved from position {} to {}",
                    old_idx + 1,
                    idx + 1
                ));
            }
            details.extend(diff.iter().cloned());
            out.push(SlDeckReviewChange {
                id_raw: next_id,
                kind: if diff.is_empty() {
                    SlReviewChangeKind::Moved
                } else {
                    SlReviewChangeKind::Modified
                },
                slide_id: Some(s.id.clone()),
                before: Some(old.clone().into()),
                after: Some(s.clone().into()),
                position_raw: idx as i64 + 1,
                title: slide_title(s),
                details,
            });
            next_id += 1;
        }
    }

    for (idx, s) in base.slides.iter().enumerate() {
        if !head_ids.contains(s.id.as_str()) {
            out.push(SlDeckReviewChange {
                id_raw: next_id,
                kind: SlReviewChangeKind::Removed,
                slide_id: Some(s.id.clone()),
                before: Some(s.clone().into()),
                after: None,
                position_raw: idx as i64 + 1,
                title: slide_title(s),
                details: vec!["Slide removed".into()],
            });
            next_id += 1;
        }
    }

    out
}

pub fn resolve_deck_typed(
    base: &SlideDeck,
    head: &SlideDeck,
    changes: &[SlDeckReviewChange],
    decisions: &[SlReviewDecisionEntry],
) -> SlideDeck {
    let dec_map: HashMap<i64, SlReviewDecision> =
        decisions.iter().map(|d| (d.id, d.decision)).collect();
    let mut slides = head.slides.clone();
    let mut theme = head.theme.clone();
    let base_order: Vec<String> = base.slides.iter().map(|s| s.id.clone()).collect();

    for c in changes {
        if dec_map.get(&c.id_raw) != Some(&SlReviewDecision::Reject) {
            continue;
        }
        match c.kind {
            SlReviewChangeKind::Theme => {
                theme = base.theme.clone();
            }
            SlReviewChangeKind::Added => {
                if let Some(sid) = c.slide_id.as_deref() {
                    slides.retain(|s| s.id != sid);
                }
            }
            SlReviewChangeKind::Removed => {
                if let Some(ref before) = c.before {
                    slides = place_after_predecessor(slides, before.clone().into(), &base_order);
                }
            }
            SlReviewChangeKind::Modified | SlReviewChangeKind::Moved => {
                if let Some(ref before_sl) = c.before {
                    let before: Slide = before_sl.clone().into();
                    if let Some(sid) = c.slide_id.as_deref() {
                        for s in &mut slides {
                            if s.id == sid {
                                *s = before.clone();
                            }
                        }
                    }
                    if c.details.iter().any(|d| d.starts_with("Moved from")) {
                        slides = place_after_predecessor(slides, before, &base_order);
                    }
                }
            }
        }
    }

    if slides.is_empty()
        && let Some(first) = base.slides.first()
    {
        slides.push(first.clone());
    }

    let mut merged_assets = base.assets.clone();
    for (k, v) in &head.assets {
        merged_assets.insert(k.clone(), v.clone());
    }

    SlideDeck {
        schema: head.schema,
        size: head.size,
        theme,
        assets: merged_assets,
        slides,
    }
}

pub fn merge_decks(base: &SlideDeck, mine: &SlideDeck, theirs: &SlideDeck) -> Option<SlideDeck> {
    let m_theme = mine.theme != base.theme;
    let t_theme = theirs.theme != base.theme;
    if m_theme && t_theme && mine.theme != theirs.theme {
        return None;
    }

    let mut base_by_id: HashMap<&str, &Slide> = HashMap::new();
    for s in &base.slides {
        base_by_id.insert(s.id.as_str(), s);
    }

    let touched = |d: &SlideDeck| -> (HashSet<String>, HashMap<String, Slide>) {
        let mut ids = HashSet::new();
        let mut by_id = HashMap::new();
        for s in &d.slides {
            by_id.insert(s.id.clone(), s.clone());
        }
        for s in &d.slides {
            if base_by_id.get(s.id.as_str()).copied() != Some(s) {
                ids.insert(s.id.clone());
            }
        }
        for s in &base.slides {
            if !by_id.contains_key(&s.id) {
                ids.insert(s.id.clone());
            }
        }
        (ids, by_id)
    };

    let (m_ids, m_by_id) = touched(mine);
    let (t_ids, t_by_id) = touched(theirs);

    for id in &m_ids {
        if t_ids.contains(id) && m_by_id.get(id) != t_by_id.get(id) {
            return None;
        }
    }

    let base_order: Vec<&str> = base.slides.iter().map(|s| s.id.as_str()).collect();
    let mine_order: Vec<&str> = mine.slides.iter().map(|s| s.id.as_str()).collect();
    let theirs_order: Vec<&str> = theirs.slides.iter().map(|s| s.id.as_str()).collect();
    let m_reordered = !moved_ids(&base_order, &mine_order).is_empty();
    let t_reordered = !moved_ids(&base_order, &theirs_order).is_empty();
    if m_reordered && t_reordered {
        return None;
    }

    let (first, second, second_ids, second_by_id) = if m_reordered {
        (mine, theirs, &t_ids, &t_by_id)
    } else {
        (theirs, mine, &m_ids, &m_by_id)
    };

    let mut slides = first.slides.clone();
    let second_order: Vec<String> = second.slides.iter().map(|s| s.id.clone()).collect();
    // Iterate in deterministic order (second_order first, then any removed ids)
    let mut ordered_ids: Vec<String> = Vec::with_capacity(second_ids.len());
    for id in &second_order {
        if second_ids.contains(id) && !ordered_ids.contains(id) {
            ordered_ids.push(id.clone());
        }
    }
    for s in &base.slides {
        if second_ids.contains(&s.id) && !ordered_ids.contains(&s.id) {
            ordered_ids.push(s.id.clone());
        }
    }
    for id in ordered_ids {
        if let Some(s) = second_by_id.get(&id) {
            if let Some(idx) = slides.iter().position(|x| x.id == id) {
                slides[idx] = s.clone();
            } else {
                slides = place_after_predecessor(slides, s.clone(), &second_order);
            }
        } else {
            slides.retain(|x| x.id != id);
        }
    }

    let mut assets = theirs.assets.clone();
    for (k, v) in &mine.assets {
        assets.insert(k.clone(), v.clone());
    }

    Some(SlideDeck {
        schema: theirs.schema,
        size: theirs.size,
        theme: if m_theme {
            mine.theme.clone()
        } else {
            theirs.theme.clone()
        },
        assets,
        slides,
    })
}

fn describe_slide_diff(a: &Slide, b: &Slide) -> Vec<String> {
    let mut details = Vec::new();
    if a.layout != b.layout {
        details.push(format!(
            "Layout: {} → {}",
            a.layout.label(),
            b.layout.label()
        ));
    }
    if a.background != b.background {
        details.push("Background colour changed".into());
    }
    if a.notes.as_deref().unwrap_or("") != b.notes.as_deref().unwrap_or("") {
        details.push("Speaker notes changed".into());
    }
    if a.hidden.unwrap_or(false) != b.hidden.unwrap_or(false) {
        details.push(
            if b.hidden.unwrap_or(false) {
                "Hidden in presentation"
            } else {
                "Shown in presentation"
            }
            .into(),
        );
    }

    let flat_a = flatten(&a.elements);
    let flat_b = flatten(&b.elements);
    let mut before: HashMap<String, SlideElement> = HashMap::new();
    for el in flat_a {
        before.insert(el.id().to_string(), el);
    }
    let mut after: HashMap<String, SlideElement> = HashMap::new();
    let mut after_order: Vec<String> = Vec::new();
    for el in flat_b {
        let id = el.id().to_string();
        if !after.contains_key(&id) {
            after_order.push(id.clone());
        }
        after.insert(id, el);
    }

    for id in &after_order {
        if let Some(el) = after.get(id) {
            if let Some(old) = before.get(id) {
                if old != el {
                    details.push(
                        if old.plain_text() != el.plain_text() {
                            "Edited text"
                        } else {
                            "Moved or restyled element"
                        }
                        .into(),
                    );
                }
            } else {
                details.push("Added element".into());
            }
        }
    }
    for id in before.keys() {
        if !after.contains_key(id) {
            details.push("Removed element".into());
        }
    }

    if details.is_empty() {
        vec!["Updated slide".into()]
    } else {
        details
    }
}

fn moved_ids<'a>(base: &[&'a str], head: &[&'a str]) -> HashSet<&'a str> {
    let head_set: HashSet<&str> = head.iter().copied().collect();
    let base_set: HashSet<&str> = base.iter().copied().collect();
    let a: Vec<&str> = base
        .iter()
        .copied()
        .filter(|id| head_set.contains(id))
        .collect();
    let b: Vec<&str> = head
        .iter()
        .copied()
        .filter(|id| base_set.contains(id))
        .collect();
    let n = a.len();
    let m = b.len();
    if n == 0 || m == 0 {
        return HashSet::new();
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut keep = HashSet::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            keep.insert(a[i]);
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    a.into_iter().filter(|id| !keep.contains(id)).collect()
}

fn place_after_predecessor(slides: Vec<Slide>, slide: Slide, order: &[String]) -> Vec<Slide> {
    let mut rest: Vec<Slide> = slides.into_iter().filter(|s| s.id != slide.id).collect();
    if let Some(at) = order.iter().position(|id| id == &slide.id)
        && at > 0
    {
        for k in (0..at).rev() {
            if let Some(idx) = rest.iter().position(|s| s.id == order[k]) {
                rest.insert(idx + 1, slide);
                return rest;
            }
        }
    }
    rest.insert(0, slide);
    rest
}

// MARK: - PPTX OpenXML Generator & Store-Only ZIP Archiver

/// Binary image asset passed into PPTX export.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SlAssetBytes {
    pub asset_id: String,
    pub bytes: Vec<u8>,
}

/// One file entry inside a `.pptx` OpenXML archive.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SlPptxEntry {
    pub path: String,
    pub data: Vec<u8>,
}

pub fn build_pptx_entries(deck: &SlideDeck, assets: &[SlAssetBytes]) -> Vec<SlPptxEntry> {
    const EMU_PER_UNIT: f64 = 6350.0;

    let safe_int = |v: f64| -> i64 {
        if !v.is_finite() {
            return 0;
        }
        v.round().clamp(i32::MIN as f64, i32::MAX as f64) as i64
    };
    let emu = |u: f64| -> i64 { safe_int(u * EMU_PER_UNIT) };
    let esc = |s: &str| -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let hex6 = |color_ref: Option<&str>, fallback: SlThemeColorKey| -> String {
        let h = resolve_color(&deck.theme, color_ref, fallback);
        h.trim_start_matches('#').chars().take(6).collect()
    };
    let alpha_tag = |opacity: Option<f64>| -> String {
        match opacity {
            Some(o) if o.is_finite() && o < 1.0 => {
                format!("<a:alpha val=\"{}\"/>", safe_int(o.max(0.0) * 100_000.0))
            }
            _ => String::new(),
        }
    };
    let fill_xml = |fill: Option<&SlideFill>,
                    opacity: Option<f64>,
                    fallback: SlThemeColorKey|
     -> String {
        let Some(fill) = fill else {
            return "<a:noFill/>".into();
        };
        match resolve_paint(&deck.theme, Some(fill), fallback) {
            SlResolvedPaint::Solid { color } => {
                let h: String = color.trim_start_matches('#').chars().take(6).collect();
                format!(
                    "<a:solidFill><a:srgbClr val=\"{h}\">{}</a:srgbClr></a:solidFill>",
                    alpha_tag(opacity)
                )
            }
            SlResolvedPaint::Gradient { angle, start, end } => {
                let ang = safe_int((angle % 360.0) * 60_000.0);
                let s6: String = start.trim_start_matches('#').chars().take(6).collect();
                let e6: String = end.trim_start_matches('#').chars().take(6).collect();
                let a = alpha_tag(opacity);
                format!(
                    "<a:gradFill><a:gsLst><a:gs pos=\"0\"><a:srgbClr val=\"{s6}\">{a}</a:srgbClr></a:gs><a:gs pos=\"100000\"><a:srgbClr val=\"{e6}\">{a}</a:srgbClr></a:gs></a:gsLst><a:lin ang=\"{ang}\" scaled=\"0\"/></a:gradFill>"
                )
            }
        }
    };

    let text_body_xml = |tb: &SlideTextBox| -> String {
        let anchor = match tb.valign.as_deref() {
            Some("middle") => "ctr",
            Some("bottom") => "b",
            _ => "t",
        };
        let inset = emu(SLIDE_INSET);
        let mut paras = String::new();
        for p in &tb.paragraphs {
            let algn = match p.align.as_deref() {
                Some("center") => "ctr",
                Some("right") => "r",
                Some("justify") => "just",
                _ => "l",
            };
            let lvl = if p.bullet.is_some() {
                p.level.unwrap_or(0)
            } else {
                0
            };
            let spc_pts = safe_int(line_height(p) * 50.0);
            let spc_bef = if p.space_before.unwrap_or(0.0) > 0.0 {
                format!(
                    "<a:spcBef><a:spcPts val=\"{}\"/></a:spcBef>",
                    safe_int(p.space_before.unwrap_or(0.0) * 50.0)
                )
            } else {
                String::new()
            };
            let bullet_xml = match p.bullet.as_deref() {
                Some("disc") => "<a:buChar char=\"•\"/>",
                Some("number") => "<a:buAutoNum type=\"arabicPeriod\"/>",
                _ => "<a:buNone/>",
            };
            let mar_l = if p.bullet.is_some() {
                format!(
                    " marL=\"{}\" indent=\"-{}\"",
                    emu(BULLET_INDENT * (lvl + 1) as f64),
                    emu(BULLET_INDENT)
                )
            } else {
                String::new()
            };
            let mut runs = String::new();
            for r in &p.runs {
                let sz = safe_int(r.size * 50.0);
                let b = if r.bold.unwrap_or(false) {
                    " b=\"1\""
                } else {
                    ""
                };
                let i = if r.italic.unwrap_or(false) {
                    " i=\"1\""
                } else {
                    ""
                };
                let u = if r.underline.unwrap_or(false) {
                    " u=\"sng\""
                } else {
                    ""
                };
                let s = if r.strike.unwrap_or(false) {
                    " strike=\"sngStrike\""
                } else {
                    ""
                };
                let face = slot_of(&deck.theme, r.font.as_deref()).office_font_name();
                let hl = match r.highlight.as_deref() {
                    Some(h) => format!(
                        "<a:highlight><a:srgbClr val=\"{}\"/></a:highlight>",
                        hex6(Some(h), SlThemeColorKey::Text)
                    ),
                    None => String::new(),
                };
                let clr = hex6(r.color.as_deref(), SlThemeColorKey::Text);
                runs.push_str(&format!(
                    "<a:r><a:rPr lang=\"en-US\" sz=\"{sz}\"{b}{i}{u}{s}><a:solidFill><a:srgbClr val=\"{clr}\"/></a:solidFill>{hl}<a:latin typeface=\"{face}\"/></a:rPr><a:t>{}</a:t></a:r>",
                    esc(&r.text)
                ));
            }
            paras.push_str(&format!(
                "<a:p><a:pPr algn=\"{algn}\" lvl=\"{lvl}\"{mar_l}><a:lnSpc><a:spcPts val=\"{spc_pts}\"/></a:lnSpc>{spc_bef}{bullet_xml}</a:pPr>{runs}</a:p>"
            ));
        }
        format!(
            "<p:txBody><a:bodyPr wrap=\"square\" lIns=\"{inset}\" tIns=\"{inset}\" rIns=\"{inset}\" bIns=\"{inset}\" anchor=\"{anchor}\"/><a:lstStyle/>{paras}</p:txBody>"
        )
    };

    let mut entries: Vec<SlPptxEntry> = Vec::new();
    let mut content_overrides = String::new();
    let mut pres_sld_ids = String::new();
    let mut pres_rels = String::new();

    // Sort assets deterministically by asset_id
    let sorted_assets: BTreeMap<&str, &[u8]> = assets
        .iter()
        .map(|a| (a.asset_id.as_str(), a.bytes.as_slice()))
        .collect();
    let mut media_map: HashMap<&str, String> = HashMap::new();
    for (media_index, (asset_id, bytes)) in (1usize..).zip(sorted_assets) {
        let mime = deck
            .assets
            .get(asset_id)
            .map(|a| a.mime.as_str())
            .unwrap_or("image/png");
        let ext = if mime.contains("jpeg") { "jpeg" } else { "png" };
        let file_name = format!("image{media_index}.{ext}");
        let media_path = format!("ppt/media/{file_name}");
        media_map.insert(asset_id, file_name);
        entries.push(SlPptxEntry {
            path: media_path,
            data: bytes.to_vec(),
        });
    }

    for (idx, slide) in deck.slides.iter().enumerate() {
        let n = idx + 1;
        let r_id = format!("rId{}", n + 2);
        pres_sld_ids.push_str(&format!("<p:sldId id=\"{}\" r:id=\"{r_id}\"/>", 255 + n));
        pres_rels.push_str(&format!(
            "<Relationship Id=\"{r_id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{n}.xml\"/>"
        ));
        content_overrides.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"
        ));

        let mut slide_rels = String::from(
            "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>",
        );
        let mut next_slide_rel: usize = 2;
        let mut next_sp_id: usize = 2;

        #[allow(clippy::too_many_arguments, clippy::type_complexity)]
        fn emit_leaf(
            el: &SlideElement,
            next_sp_id: &mut usize,
            next_slide_rel: &mut usize,
            slide_rels: &mut String,
            media_map: &HashMap<&str, String>,
            safe_int: &dyn Fn(f64) -> i64,
            emu: &dyn Fn(f64) -> i64,
            esc: &dyn Fn(&str) -> String,
            hex6: &dyn Fn(Option<&str>, SlThemeColorKey) -> String,
            alpha_tag: &dyn Fn(Option<f64>) -> String,
            fill_xml: &dyn Fn(Option<&SlideFill>, Option<f64>, SlThemeColorKey) -> String,
            text_body_xml: &dyn Fn(&SlideTextBox) -> String,
        ) -> String {
            if el.is_image_slot() {
                return String::new();
            }
            let sp_id = *next_sp_id;
            *next_sp_id += 1;
            let f = el.frame();
            let rot_attr = match el.rotation() {
                Some(r) if r != 0.0 => format!(" rot=\"{}\"", safe_int(r * 60_000.0)),
                _ => String::new(),
            };
            let xfrm = format!(
                "<a:xfrm{rot_attr}><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm>",
                emu(f.x),
                emu(f.y),
                emu(f.w.abs().max(1.0)),
                emu(f.h.abs().max(1.0))
            );

            match el {
                SlideElement::Text(t) => format!(
                    "<p:sp><p:nvSpPr><p:cNvPr id=\"{sp_id}\" name=\"{}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr>{xfrm}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>{}</p:sp>",
                    esc(&t.id),
                    text_body_xml(&t.text_box())
                ),
                SlideElement::Shape(s) => {
                    let fill = fill_xml(s.fill.as_ref(), s.fill_opacity, SlThemeColorKey::Text);
                    let ln = match (s.stroke.as_deref(), s.stroke_width) {
                        (Some(st), Some(sw)) if sw > 0.0 => {
                            let dash = format!(
                                "<a:prstDash val=\"{}\"/>",
                                s.dash.unwrap_or(SlDash::Solid).pptx_value()
                            );
                            format!(
                                "<a:ln w=\"{}\"><a:solidFill><a:srgbClr val=\"{}\">{}</a:srgbClr></a:solidFill>{dash}</a:ln>",
                                emu(sw),
                                hex6(Some(st), SlThemeColorKey::Text),
                                alpha_tag(s.stroke_opacity)
                            )
                        }
                        _ => "<a:ln><a:noFill/></a:ln>".into(),
                    };
                    let tx = match &s.text {
                        Some(tb) => text_body_xml(tb),
                        None => "<p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody>".into(),
                    };
                    format!(
                        "<p:sp><p:nvSpPr><p:cNvPr id=\"{sp_id}\" name=\"{}\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{xfrm}<a:prstGeom prst=\"{}\"><a:avLst/></a:prstGeom>{fill}{ln}</p:spPr>{tx}</p:sp>",
                        esc(&s.id),
                        s.shape.pptx_raw_value()
                    )
                }
                SlideElement::Line(l) => {
                    let flip_h = if l.frame.w < 0.0 { " flipH=\"1\"" } else { "" };
                    let flip_v = if l.frame.h < 0.0 { " flipV=\"1\"" } else { "" };
                    let lxfrm = format!(
                        "<a:xfrm{rot_attr}{flip_h}{flip_v}><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm>",
                        emu(f.x.min(f.x + f.w)),
                        emu(f.y.min(f.y + f.h)),
                        emu(f.w.abs().max(1.0)),
                        emu(f.h.abs().max(1.0))
                    );
                    let head = if l.start_arrow.unwrap_or(false) {
                        "<a:headEnd type=\"triangle\" w=\"med\" len=\"med\"/>"
                    } else {
                        ""
                    };
                    let tail = if l.end_arrow.unwrap_or(false) {
                        "<a:tailEnd type=\"triangle\" w=\"med\" len=\"med\"/>"
                    } else {
                        ""
                    };
                    let dash = format!(
                        "<a:prstDash val=\"{}\"/>",
                        l.dash.unwrap_or(SlDash::Solid).pptx_value()
                    );
                    format!(
                        "<p:cxnSp><p:nvCxnSpPr><p:cNvPr id=\"{sp_id}\" name=\"{}\"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr>{lxfrm}<a:prstGeom prst=\"line\"><a:avLst/></a:prstGeom><a:ln w=\"{}\"><a:solidFill><a:srgbClr val=\"{}\">{}</a:srgbClr></a:solidFill>{dash}{head}{tail}</a:ln></p:spPr></p:cxnSp>",
                        esc(&l.id),
                        emu(l.stroke_width),
                        hex6(Some(&l.stroke), SlThemeColorKey::Text),
                        alpha_tag(l.stroke_opacity)
                    )
                }
                SlideElement::Image(img) => {
                    let Some(file_name) = media_map.get(img.asset.as_str()) else {
                        return String::new();
                    };
                    let img_rel_id = format!("rId{}", *next_slide_rel);
                    *next_slide_rel += 1;
                    slide_rels.push_str(&format!(
                        "<Relationship Id=\"{img_rel_id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/{file_name}\"/>"
                    ));
                    format!(
                        "<p:pic><p:nvPicPr><p:cNvPr id=\"{sp_id}\" name=\"{}\" descr=\"{}\"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{img_rel_id}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{xfrm}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
                        esc(&img.id),
                        esc(img.alt.as_deref().unwrap_or(""))
                    )
                }
                SlideElement::Group(g) => {
                    let mut ch = String::new();
                    for child in &g.elements {
                        ch.push_str(&emit_leaf(
                            child,
                            next_sp_id,
                            next_slide_rel,
                            slide_rels,
                            media_map,
                            safe_int,
                            emu,
                            esc,
                            hex6,
                            alpha_tag,
                            fill_xml,
                            text_body_xml,
                        ));
                    }
                    let gx = emu(g.frame.x);
                    let gy = emu(g.frame.y);
                    let gw = emu(g.frame.w.max(1.0));
                    let gh = emu(g.frame.h.max(1.0));
                    format!(
                        "<p:grpSp><p:nvGrpSpPr><p:cNvPr id=\"{sp_id}\" name=\"{}\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"{gx}\" y=\"{gy}\"/><a:ext cx=\"{gw}\" cy=\"{gh}\"/><a:chOff x=\"{gx}\" y=\"{gy}\"/><a:chExt cx=\"{gw}\" cy=\"{gh}\"/></a:xfrm></p:grpSpPr>{ch}</p:grpSp>",
                        esc(&g.id)
                    )
                }
            }
        }

        let mut shapes_xml = String::new();
        for el in &slide.elements {
            shapes_xml.push_str(&emit_leaf(
                el,
                &mut next_sp_id,
                &mut next_slide_rel,
                &mut slide_rels,
                &media_map,
                &safe_int,
                &emu,
                &esc,
                &hex6,
                &alpha_tag,
                &fill_xml,
                &text_body_xml,
            ));
        }

        let default_bg = SlideFill::Solid("background".into());
        let bg_fill = fill_xml(
            Some(
                slide
                    .background
                    .as_ref()
                    .map(|b| &b.color)
                    .unwrap_or(&default_bg),
            ),
            None,
            SlThemeColorKey::Background,
        );
        let show_attr = if slide.hidden.unwrap_or(false) {
            " show=\"0\""
        } else {
            ""
        };

        if let Some(notes) = slide.notes.as_deref()
            && !notes.trim().is_empty()
        {
            let note_rel_id = format!("rId{next_slide_rel}");
            next_slide_rel += 1;
            let _ = next_slide_rel;
            slide_rels.push_str(&format!(
                "<Relationship Id=\"{note_rel_id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide\" Target=\"../notesSlides/notesSlide{n}.xml\"/>"
            ));
            content_overrides.push_str(&format!(
                "<Override PartName=\"/ppt/notesSlides/notesSlide{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml\"/>"
            ));
            let note_xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:notes xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Notes\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>",
                esc(notes)
            );
            entries.push(SlPptxEntry {
                path: format!("ppt/notesSlides/notesSlide{n}.xml"),
                data: note_xml.into_bytes(),
            });
            entries.push(SlPptxEntry {
                path: format!("ppt/notesSlides/_rels/notesSlide{n}.xml.rels"),
                data: format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"../slides/slide{n}.xml\"/></Relationships>"
                )
                .into_bytes(),
            });
        }

        let slide_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"{show_attr}><p:cSld><p:bg><p:bgPr>{bg_fill}<a:effectLst/></p:bgPr></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>{shapes_xml}</p:spTree></p:cSld></p:sld>"
        );
        entries.push(SlPptxEntry {
            path: format!("ppt/slides/slide{n}.xml"),
            data: slide_xml.into_bytes(),
        });
        entries.push(SlPptxEntry {
            path: format!("ppt/slides/_rels/slide{n}.xml.rels"),
            data: format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{slide_rels}</Relationships>"
            )
            .into_bytes(),
        });
    }

    let pres_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>{pres_sld_ids}</p:sldIdLst><p:sldSz cx=\"12192000\" cy=\"6858000\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>"
    );
    let pres_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"theme/theme1.xml\"/>{pres_rels}</Relationships>"
    );
    let master_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst></p:sldMaster>";
    let layout_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>";
    let theme_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Vesper\"><a:themeElements><a:clrScheme name=\"Vesper\"><a:dk1><a:srgbClr val=\"111418\"/></a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"1F2328\"/></a:dk2><a:lt2><a:srgbClr val=\"F3F5F9\"/></a:lt2><a:accent1><a:srgbClr val=\"3B6FE0\"/></a:accent1><a:accent2><a:srgbClr val=\"E8A33D\"/></a:accent2><a:accent3><a:srgbClr val=\"4CB782\"/></a:accent3><a:accent4><a:srgbClr val=\"8B9CFF\"/></a:accent4><a:accent5><a:srgbClr val=\"D1495B\"/></a:accent5><a:accent6><a:srgbClr val=\"5F6673\"/></a:accent6><a:hlink><a:srgbClr val=\"3B6FE0\"/></a:hlink><a:folHlink><a:srgbClr val=\"7B4FA0\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"Vesper\"><a:majorFont><a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"Vesper\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>";
    let content_types_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/><Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>{content_overrides}</Types>"
    );
    let root_rels_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>";

    entries.insert(
        0,
        SlPptxEntry {
            path: "[Content_Types].xml".into(),
            data: content_types_xml.into_bytes(),
        },
    );
    entries.insert(
        1,
        SlPptxEntry {
            path: "_rels/.rels".into(),
            data: root_rels_xml.as_bytes().to_vec(),
        },
    );
    entries.push(SlPptxEntry {
        path: "ppt/presentation.xml".into(),
        data: pres_xml.into_bytes(),
    });
    entries.push(SlPptxEntry {
        path: "ppt/_rels/presentation.xml.rels".into(),
        data: pres_rels_xml.into_bytes(),
    });
    entries.push(SlPptxEntry {
        path: "ppt/slideMasters/slideMaster1.xml".into(),
        data: master_xml.as_bytes().to_vec(),
    });
    entries.push(SlPptxEntry {
        path: "ppt/slideMasters/_rels/slideMaster1.xml.rels".into(),
        data: "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/></Relationships>"
            .as_bytes()
            .to_vec(),
    });
    entries.push(SlPptxEntry {
        path: "ppt/slideLayouts/slideLayout1.xml".into(),
        data: layout_xml.as_bytes().to_vec(),
    });
    entries.push(SlPptxEntry {
        path: "ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(),
        data: "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>"
            .as_bytes()
            .to_vec(),
    });
    entries.push(SlPptxEntry {
        path: "ppt/theme/theme1.xml".into(),
        data: theme_xml.as_bytes().to_vec(),
    });
    entries
}

/// Packages PPTX entries into a valid store-only ZIP archive (method 0, IEEE CRC32).
pub fn zip_store_entries(entries: &[SlPptxEntry]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    0xEDB8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
            }
        }
        crc ^ 0xFFFF_FFFF
    }

    let mut out = Vec::new();
    let mut central = Vec::new();

    for entry in entries {
        let name = entry.path.as_bytes();
        let raw = &entry.data;
        let crc = crc32(raw);
        let local_offset = out.len() as u32;

        // Local file header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5421u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(raw);

        // Central directory header (PK\x01\x02)
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x5421u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        central.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name);
    }

    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory (PK\x05\x06)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
