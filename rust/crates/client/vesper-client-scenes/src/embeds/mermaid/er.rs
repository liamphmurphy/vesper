//! `erDiagram` parser, entity table sizing, layout-input builder, and SVG renderer.

use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;

use regex::Regex;

use super::scan::{EmMermaidLine, EmMermaidSource, first_word, keyword};
use super::shapes::PAD_X;
use super::svg::{
    FONT_SIZE, MermaidMarker, MermaidStyle, SMALL_SIZE, SvgBuilder, collapse, decode_entities,
    label_lines, line_height, lines_width, svg_num, text_width, unquote, wrap_lines,
};
use super::{
    EmGraphDirection, EmGraphEdge, EmGraphInput, EmGraphLayout, EmGraphNode, EmMermaidDrawing,
    EmMermaidError, EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme, MAX_EDGES,
    MAX_NODES, MAX_ROWS,
};

static ER_SYM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\|o|\|\||\}o|\}\|)(--|\.\.|\.-|-\.)(o\||\|\||o\{|\|\{)").unwrap()
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EmErCardinality {
    ZeroOrOne,
    ExactlyOne,
    ZeroOrMore,
    OneOrMore,
}

impl EmErCardinality {
    fn marker(self) -> MermaidMarker {
        match self {
            Self::ZeroOrOne => MermaidMarker::ErZeroOne,
            Self::ExactlyOne => MermaidMarker::ErOne,
            Self::ZeroOrMore => MermaidMarker::ErZeroMany,
            Self::OneOrMore => MermaidMarker::ErOneMany,
        }
    }

    fn from_left(s: &str) -> Option<Self> {
        match s {
            "|o" => Some(Self::ZeroOrOne),
            "||" => Some(Self::ExactlyOne),
            "}o" => Some(Self::ZeroOrMore),
            "}|" => Some(Self::OneOrMore),
            _ => None,
        }
    }

    fn from_right(s: &str) -> Option<Self> {
        match s {
            "o|" => Some(Self::ZeroOrOne),
            "||" => Some(Self::ExactlyOne),
            "o{" => Some(Self::ZeroOrMore),
            "|{" => Some(Self::OneOrMore),
            _ => None,
        }
    }

    fn from_words(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "only one" | "exactly one" | "1" => Some(Self::ExactlyOne),
            "zero or one" | "one or zero" => Some(Self::ZeroOrOne),
            "one or more" | "one or many" | "many(1)" | "1+" => Some(Self::OneOrMore),
            "zero or more" | "zero or many" | "many(0)" | "0+" => Some(Self::ZeroOrMore),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EmErColumn {
    Type,
    Name,
    Keys,
    Comment,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmErAttribute {
    pub attr_type: String,
    pub name: String,
    pub keys: Vec<String>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmErRelationship {
    pub from: String,
    pub to: String,
    pub from_cardinality: EmErCardinality,
    pub to_cardinality: EmErCardinality,
    pub identifying: bool,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmErEntitySummary {
    pub id: String,
    pub label: String,
    pub attributes: Vec<EmErAttribute>,
    pub columns: Vec<EmErColumn>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmErParsed {
    pub entities: Vec<EmErEntitySummary>,
    pub relationships: Vec<EmErRelationship>,
}

#[derive(Debug, Clone)]
pub struct ErEntity {
    pub id: String,
    pub label: String,
    pub attributes: Vec<EmErAttribute>,
    pub classes: Vec<String>,
    pub style: MermaidStyle,
}

struct ErBox {
    title: Vec<String>,
    header_height: f64,
    columns: Vec<(EmErColumn, f64)>,
    size: EmMermaidSize,
}

#[derive(Debug, Clone)]
pub struct MermaidER {
    pub direction: EmGraphDirection,
    pub entities: HashMap<String, ErEntity>,
    pub order: Vec<String>,
    pub relationships: Vec<EmErRelationship>,
    pub class_defs: HashMap<String, MermaidStyle>,
}

impl Default for MermaidER {
    fn default() -> Self {
        Self {
            direction: EmGraphDirection::Down,
            entities: HashMap::new(),
            order: Vec::new(),
            relationships: Vec::new(),
            class_defs: HashMap::new(),
        }
    }
}

impl MermaidER {
    const ROW_SIZE: f64 = SMALL_SIZE;
    const HEADER_PAD_Y: f64 = 9.0;
    const CELL_PAD_X: f64 = 10.0;
    const COLUMN_GAP: f64 = 14.0;
    const CORNER: f64 = 5.0;

    fn row_height() -> f64 {
        line_height(Self::ROW_SIZE) + 8.0
    }

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut er = Self::default();
        let mut block: Option<(String, i64)> = None;
        let mut skipping_block = false;
        let mut stmts: VecDeque<EmMermaidLine> = VecDeque::new();
        let mut pending: VecDeque<EmMermaidLine> = VecDeque::new();
        if !doc.header_rest.is_empty() {
            pending.push_back(EmMermaidLine {
                number: doc.header_line,
                text: doc.header_rest.clone(),
            });
        }
        pending.extend(doc.lines.iter().cloned());

        loop {
            let stmt = if let Some(st) = stmts.pop_front() {
                st
            } else if let Some(next) = pending.pop_front() {
                if block.is_some() {
                    next
                } else {
                    for piece in Self::split_statements(&next.text) {
                        stmts.push_back(EmMermaidLine {
                            number: next.number,
                            text: piece,
                        });
                    }
                    continue;
                }
            } else {
                break;
            };
            let t = stmt.text.as_str();
            if let Some((open_id, _)) = block.clone() {
                let mut body = t;
                let closes = body.ends_with('}');
                if closes {
                    body = body[..body.len() - 1].trim();
                }
                if !body.is_empty() {
                    let attr = Self::parse_attribute(body, stmt.number)?;
                    if let Some(e) = er.entities.get_mut(&open_id) {
                        e.attributes.push(attr);
                    }
                }
                if closes {
                    block = None;
                }
                continue;
            }
            if skipping_block {
                if t.contains('}') {
                    skipping_block = false;
                }
                continue;
            }
            if t == "}" {
                return Err(EmMermaidError::Syntax {
                    line: stmt.number,
                    message: "\"}\" without an entity block".into(),
                });
            }
            if let Some(rest) = keyword(t, "direction") {
                if let Some(d) = EmGraphDirection::from_mermaid(&rest) {
                    er.direction = d;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "classDef") {
                let (names, css) = first_word(&rest);
                let style = MermaidStyle::parse_css(&css);
                for n in names.split(',').filter(|x| !x.is_empty()) {
                    er.class_defs.insert(n.to_string(), style.clone());
                }
                continue;
            }
            if let Some(rest) = keyword(t, "class") {
                let (ids, cls) = first_word(&rest);
                for id in ids.split(',').map(str::trim).filter(|x| !x.is_empty()) {
                    er.touch(id);
                    if let Some(e) = er.entities.get_mut(id) {
                        e.classes.push(cls.clone());
                    }
                }
                continue;
            }
            if let Some(rest) = keyword(t, "style") {
                let (id, css) = first_word(&rest);
                if id.is_empty() {
                    continue;
                }
                er.touch(&id);
                let parsed = MermaidStyle::parse_css(&css);
                if let Some(e) = er.entities.get_mut(&id) {
                    e.style = parsed.merged_over(&e.style);
                }
                continue;
            }
            if t.starts_with("accTitle") || t.starts_with("accDescr") || t.starts_with("click ") {
                if t.starts_with("accDescr") && t.contains('{') && !t.contains('}') {
                    skipping_block = true;
                }
                continue;
            }
            if er.parse_relationship(t, stmt.number)? {
                continue;
            }
            if let Some(opened) = er.parse_entity(t, stmt.number)? {
                block = Some((opened, stmt.number));
            }
        }

        if let Some((open_id, line)) = block {
            return Err(EmMermaidError::Syntax {
                line,
                message: format!("entity \"{open_id}\" isn't closed with }}"),
            });
        }
        if er.entities.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "the diagram has no entities".into(),
            });
        }
        let rows: usize = er.entities.values().map(|e| e.attributes.len()).sum();
        if er.entities.len() > MAX_NODES || er.relationships.len() > MAX_EDGES || rows > MAX_ROWS {
            return Err(EmMermaidError::TooLarge);
        }
        Ok(er)
    }

    fn split_statements(s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = String::new();
        let mut quoted = false;
        for ch in s.chars() {
            if ch == '"' {
                quoted = !quoted;
            }
            if ch == ';' && !quoted {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                current.clear();
                continue;
            }
            current.push(ch);
        }
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
        out
    }

    fn is_valid_id(s: &str) -> bool {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
    }

    fn reference(
        s: &str,
        line: i64,
    ) -> Result<(String, Option<String>, Option<String>), EmMermaidError> {
        let mut t = s.trim();
        let id: String;
        let mut quoted = false;
        if let Some(after_open) = t.strip_prefix('"') {
            let Some(close) = after_open.find('"') else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "a quoted entity name isn't closed".into(),
                });
            };
            id = after_open[..close].to_string();
            t = &after_open[close + 1..];
            quoted = true;
        } else {
            let end = t.find(['[', ':', ' ', '\t']).unwrap_or(t.len());
            id = t[..end].to_string();
            t = &t[end..];
        }
        let mut alias = None;
        if let Some(after_open) = t.strip_prefix('[') {
            let Some(close) = after_open.rfind(']') else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "an entity alias isn't closed with ]".into(),
                });
            };
            let a = unquote(&after_open[..close]);
            if !a.is_empty() {
                alias = Some(a);
            }
            t = &after_open[close + 1..];
        }
        let mut cls = None;
        if let Some(rest) = t.strip_prefix(":::") {
            let c = rest.trim();
            if !c.is_empty() {
                cls = Some(c.to_string());
            }
            t = "";
        }
        let leftover = t.trim();
        let valid = if quoted {
            !id.is_empty()
        } else {
            Self::is_valid_id(&id)
        };
        if !leftover.is_empty() || !valid {
            return Err(EmMermaidError::Syntax {
                line,
                message: if id.is_empty() && leftover.is_empty() {
                    "expected an entity".into()
                } else {
                    "expected an entity or a relationship like A ||--o{ B : label".into()
                },
            });
        }
        Ok((id, alias, cls))
    }

    fn touch(&mut self, id: &str) {
        if self.entities.contains_key(id) {
            return;
        }
        self.entities.insert(
            id.to_string(),
            ErEntity {
                id: id.to_string(),
                label: id.to_string(),
                attributes: Vec::new(),
                classes: Vec::new(),
                style: MermaidStyle::default(),
            },
        );
        self.order.push(id.to_string());
    }

    fn declare(&mut self, (id, alias, cls): (String, Option<String>, Option<String>)) -> String {
        self.touch(&id);
        if let Some(e) = self.entities.get_mut(&id) {
            if let Some(a) = alias {
                e.label = a;
            }
            if let Some(c) = cls {
                e.classes.push(c);
            }
        }
        id
    }

    fn unquoted_index(target: char, t: &str) -> Option<usize> {
        let mut quoted = false;
        for (i, ch) in t.char_indices() {
            if ch == '"' {
                quoted = !quoted;
            } else if !quoted && ch == target {
                return Some(i);
            }
        }
        None
    }

    fn parse_entity(&mut self, t: &str, line: i64) -> Result<Option<String>, EmMermaidError> {
        let (head, inner) = match Self::unquoted_index('{', t) {
            Some(brace) => (&t[..brace], Some(t[brace + 1..].trim())),
            None => (t, None),
        };
        let rf = Self::reference(head, line)?;
        let id = self.declare(rf);
        let Some(mut body) = inner else {
            return Ok(None);
        };
        let closes = body.ends_with('}');
        if closes {
            body = body[..body.len() - 1].trim();
        }
        if !body.is_empty() {
            let attr = Self::parse_attribute(body, line)?;
            if let Some(e) = self.entities.get_mut(&id) {
                e.attributes.push(attr);
            }
        }
        Ok(if closes { None } else { Some(id) })
    }

    fn parse_attribute(s: &str, line: i64) -> Result<EmErAttribute, EmMermaidError> {
        let mut t = s.trim();
        let mut comment = None;
        if let Some(before_close) = t.strip_suffix('"')
            && let Some(open) = before_close.rfind('"')
        {
            let c = collapse(&decode_entities(&before_close[open + 1..]));
            if !c.is_empty() {
                comment = Some(c);
            }
            t = before_close[..open].trim();
        }
        let words: Vec<&str> = t.split([' ', '\t']).filter(|w| !w.is_empty()).collect();
        if words.len() < 2 {
            return Err(EmMermaidError::Syntax {
                line,
                message: "an attribute needs a type and a name, like string email".into(),
            });
        }
        let mut keys = Vec::new();
        let rest_joined = words[2..].join(" ");
        for k in rest_joined.split([',', ' ']).filter(|p| !p.is_empty()) {
            if k.starts_with('"') {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "an attribute comment isn't closed".into(),
                });
            }
            let key = k.to_ascii_uppercase();
            if !matches!(key.as_str(), "PK" | "FK" | "UK") {
                let preview: String = k.chars().take(24).collect();
                return Err(EmMermaidError::Syntax {
                    line,
                    message: format!("\"{preview}\" isn't a key (PK, FK or UK)"),
                });
            }
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        Ok(EmErAttribute {
            attr_type: words[0].to_string(),
            name: words[1].to_string(),
            keys,
            comment,
        })
    }

    fn label_colon(t: &str) -> Option<usize> {
        let mut quoted = false;
        let mut depth = 0usize;
        let mut chars = t.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if c == '"' {
                quoted = !quoted;
            } else if !quoted {
                if c == '[' {
                    depth += 1;
                }
                if c == ']' {
                    depth = depth.saturating_sub(1);
                }
                if c == ':' && depth == 0 {
                    if t[i..].starts_with(":::") {
                        chars.next();
                        chars.next();
                        continue;
                    }
                    return Some(i);
                }
            }
        }
        None
    }

    fn words(s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = String::new();
        let mut quoted = false;
        for ch in s.chars() {
            if ch == '"' {
                quoted = !quoted;
            }
            if !quoted && (ch == ' ' || ch == '\t') {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
                continue;
            }
            current.push(ch);
        }
        if !current.is_empty() {
            out.push(current);
        }
        out
    }

    fn parse_relationship(&mut self, t: &str, line: i64) -> Result<bool, EmMermaidError> {
        let (spec, label) = match Self::label_colon(t) {
            Some(colon) => {
                let l = unquote(&t[colon + 1..]);
                (&t[..colon], (!l.is_empty()).then_some(l))
            }
            None => (t, None),
        };

        let outside_quotes =
            |byte_idx: usize| spec[..byte_idx].chars().filter(|&c| c == '"').count() % 2 == 0;

        let (lhs, rhs, left, right, identifying) = if let Some(caps) = ER_SYM_RE
            .captures_iter(spec)
            .find(|c| outside_quotes(c.get(0).unwrap().start()))
        {
            let m = caps.get(0).unwrap();
            let l = EmErCardinality::from_left(caps.get(1).unwrap().as_str());
            let r = EmErCardinality::from_right(caps.get(3).unwrap().as_str());
            if let (Some(l), Some(r)) = (l, r) {
                (
                    spec[..m.start()].to_string(),
                    spec[m.end()..].to_string(),
                    l,
                    r,
                    caps.get(2).unwrap().as_str() == "--",
                )
            } else {
                return Ok(false);
            }
        } else {
            let words = Self::words(spec);
            if words.len() < 4 {
                return Ok(false);
            }
            let Some(to) = (2..words.len() - 2).find(|&idx| words[idx].eq_ignore_ascii_case("to"))
            else {
                return Ok(false);
            };
            let mut left_words = words[1..to].to_vec();
            let identifying = !left_words
                .last()
                .is_some_and(|w| w.eq_ignore_ascii_case("optionally"));
            if !identifying {
                left_words.pop();
            }
            let left_phrase = left_words.join(" ");
            let right_phrase = words[to + 1..words.len() - 1].join(" ");
            let Some(l) = EmErCardinality::from_words(&left_phrase) else {
                let preview: String = left_phrase.chars().take(24).collect();
                return Err(EmMermaidError::Syntax {
                    line,
                    message: format!("\"{preview}\" isn't a cardinality"),
                });
            };
            let Some(r) = EmErCardinality::from_words(&right_phrase) else {
                let preview: String = right_phrase.chars().take(24).collect();
                return Err(EmMermaidError::Syntax {
                    line,
                    message: format!("\"{preview}\" isn't a cardinality"),
                });
            };
            (
                words[0].clone(),
                words[words.len() - 1].clone(),
                l,
                r,
                identifying,
            )
        };

        if lhs.trim().is_empty() || rhs.trim().is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a relationship needs an entity on both ends".into(),
            });
        }
        let a = Self::reference(&lhs, line)?;
        let b = Self::reference(&rhs, line)?;
        let from = self.declare(a);
        let to = self.declare(b);
        self.relationships.push(EmErRelationship {
            from,
            to,
            from_cardinality: left,
            to_cardinality: right,
            identifying,
            label,
        });
        Ok(true)
    }

    fn cell(c: EmErColumn, a: &EmErAttribute) -> String {
        match c {
            EmErColumn::Type => a.attr_type.clone(),
            EmErColumn::Name => a.name.clone(),
            EmErColumn::Keys => a.keys.join(", "),
            EmErColumn::Comment => a.comment.clone().unwrap_or_default(),
        }
    }

    fn cell_width(c: EmErColumn, text: &str) -> f64 {
        text_width(
            text,
            Self::ROW_SIZE,
            c == EmErColumn::Keys,
            c == EmErColumn::Comment,
        )
    }

    fn compute_box(e: &ErEntity) -> ErBox {
        let title = wrap_lines(&label_lines(&e.label), 260.0, FONT_SIZE, true);
        let header_height = line_height(FONT_SIZE) * title.len() as f64 + Self::HEADER_PAD_Y * 2.0;
        let mut columns = Vec::new();
        for c in [
            EmErColumn::Type,
            EmErColumn::Name,
            EmErColumn::Keys,
            EmErColumn::Comment,
        ] {
            let w = e
                .attributes
                .iter()
                .map(|a| Self::cell_width(c, &Self::cell(c, a)))
                .fold(0.0, f64::max);
            if w > 0.0 {
                columns.push((c, w.ceil()));
            }
        }
        let table_width = if columns.is_empty() {
            0.0
        } else {
            columns.iter().map(|(_, w)| *w).sum::<f64>()
                + Self::COLUMN_GAP * (columns.len() - 1) as f64
                + Self::CELL_PAD_X * 2.0
        };
        let width = (lines_width(&title, FONT_SIZE, true) + PAD_X * 2.0)
            .max(table_width)
            .max(90.0);
        let height = header_height + Self::row_height() * e.attributes.len() as f64;
        ErBox {
            title,
            header_height,
            columns,
            size: EmMermaidSize {
                width: width.ceil(),
                height,
            },
        }
    }

    pub fn parsed_summary(&self) -> EmErParsed {
        let entities = self
            .order
            .iter()
            .filter_map(|id| self.entities.get(id))
            .map(|e| {
                let b = Self::compute_box(e);
                EmErEntitySummary {
                    id: e.id.clone(),
                    label: e.label.clone(),
                    attributes: e.attributes.clone(),
                    columns: b.columns.into_iter().map(|(c, _)| c).collect(),
                }
            })
            .collect();
        EmErParsed {
            entities,
            relationships: self.relationships.clone(),
        }
    }

    fn style(&self, e: &ErEntity) -> MermaidStyle {
        let mut out = self.class_defs.get("default").cloned().unwrap_or_default();
        for cls in &e.classes {
            if let Some(d) = self.class_defs.get(cls) {
                out = d.merged_over(&out);
            }
        }
        e.style.merged_over(&out)
    }

    pub fn graph_input(&self) -> EmGraphInput {
        let mut input = EmGraphInput::new(self.direction);
        input.layer_spacing = 56.0;
        input.node_spacing = 40.0;
        let lh = line_height(FONT_SIZE);
        for id in &self.order {
            if let Some(e) = self.entities.get(id) {
                let b = Self::compute_box(e);
                input.add_node(EmGraphNode {
                    id: id.clone(),
                    size: b.size,
                    parent: None,
                    seq: 0,
                });
            }
        }
        for (i, r) in self.relationships.iter().enumerate() {
            let label = r.label.as_deref().map(|l| {
                let lines = wrap_lines(&label_lines(l), 200.0, FONT_SIZE, false);
                EmMermaidSize {
                    width: lines_width(&lines, FONT_SIZE, false) + 8.0,
                    height: lh * lines.len() as f64 + 4.0,
                }
            });
            input.edges.push(EmGraphEdge {
                id: format!("e{i}"),
                source: r.from.clone(),
                target: r.to.clone(),
                label,
            });
        }
        input
    }

    fn rounded_rect(r: EmMermaidRect, top: f64, bottom: f64) -> String {
        let mut d = format!("M{},{}", svg_num(r.x), svg_num(r.y + top));
        if top > 0.0 {
            d.push_str(&format!(
                " Q{},{} {},{}",
                svg_num(r.x),
                svg_num(r.y),
                svg_num(r.x + top),
                svg_num(r.y)
            ));
        }
        d.push_str(&format!(" L{},{}", svg_num(r.max_x() - top), svg_num(r.y)));
        if top > 0.0 {
            d.push_str(&format!(
                " Q{},{} {},{}",
                svg_num(r.max_x()),
                svg_num(r.y),
                svg_num(r.max_x()),
                svg_num(r.y + top)
            ));
        }
        d.push_str(&format!(
            " L{},{}",
            svg_num(r.max_x()),
            svg_num(r.max_y() - bottom)
        ));
        if bottom > 0.0 {
            d.push_str(&format!(
                " Q{},{} {},{}",
                svg_num(r.max_x()),
                svg_num(r.max_y()),
                svg_num(r.max_x() - bottom),
                svg_num(r.max_y())
            ));
        }
        d.push_str(&format!(
            " L{},{}",
            svg_num(r.x + bottom),
            svg_num(r.max_y())
        ));
        if bottom > 0.0 {
            d.push_str(&format!(
                " Q{},{} {},{}",
                svg_num(r.x),
                svg_num(r.max_y()),
                svg_num(r.x),
                svg_num(r.max_y() - bottom)
            ));
        }
        d.push_str(" Z");
        d
    }

    pub fn draw_with_layout(
        &self,
        layout: &EmGraphLayout,
        theme: &EmMermaidTheme,
        title: Option<&str>,
    ) -> EmMermaidDrawing {
        let node_map = layout.node_map();
        let edge_map = layout.edge_map();
        let label_map = layout.label_map();

        let mut svg = SvgBuilder::new(theme.clone());
        let size = svg.begin_diagram(layout.size, title, 16.0);
        let mut frames = Vec::new();

        for id in &self.order {
            let (Some(e), Some(&r)) = (self.entities.get(id), node_map.get(id.as_str())) else {
                continue;
            };
            let b = Self::compute_box(e);
            self.draw_entity(&mut svg, e, &b, r, theme);
            frames.push(r);
        }

        for (i, rel) in self.relationships.iter().enumerate() {
            let key = format!("e{i}");
            let Some(&pts) = edge_map.get(key.as_str()) else {
                continue;
            };
            if pts.len() < 2 {
                continue;
            }
            svg.edge(
                pts,
                &theme.muted,
                1.25,
                (!rel.identifying).then_some("6 4"),
                Some(rel.from_cardinality.marker()),
                Some(rel.to_cardinality.marker()),
            );
        }

        for (i, rel) in self.relationships.iter().enumerate() {
            let Some(label) = rel.label.as_deref() else {
                continue;
            };
            let key = format!("e{i}");
            let Some(&r) = label_map.get(key.as_str()) else {
                continue;
            };
            let lines = wrap_lines(&label_lines(label), 200.0, FONT_SIZE, false);
            svg.edge_label(&lines, r, None, FONT_SIZE);
        }
        svg.end_diagram();

        EmMermaidDrawing {
            svg: svg.document(size, title),
            node_frames: frames,
            texts: svg.texts,
        }
    }

    fn draw_entity(
        &self,
        svg: &mut SvgBuilder,
        e: &ErEntity,
        b: &ErBox,
        r: EmMermaidRect,
        theme: &EmMermaidTheme,
    ) {
        let st = self.style(e);
        let stroke = st.stroke.as_deref().unwrap_or(&theme.node_stroke);
        let rows = e.attributes.len();
        let row_h = Self::row_height();

        svg.rect(r, Self::CORNER, &theme.background, None, None, None, None);
        let header = EmMermaidRect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: b.header_height,
        };
        let header_path = Self::rounded_rect(
            header,
            Self::CORNER,
            if rows == 0 { Self::CORNER } else { 0.0 },
        );
        svg.add(
            "path",
            &[
                ("d", Some(header_path)),
                (
                    "fill",
                    Some(st.fill.as_deref().unwrap_or(stroke).to_string()),
                ),
                (
                    "fill-opacity",
                    st.fill.is_none().then(|| "0.14".to_string()),
                ),
            ],
        );

        let mut i = 1usize;
        while i < rows {
            let row = EmMermaidRect {
                x: r.x,
                y: header.max_y() + row_h * i as f64,
                width: r.width,
                height: row_h,
            };
            svg.add(
                "path",
                &[
                    (
                        "d",
                        Some(Self::rounded_rect(
                            row,
                            0.0,
                            if i == rows - 1 { Self::CORNER } else { 0.0 },
                        )),
                    ),
                    ("fill", Some(theme.node_fill.clone())),
                ],
            );
            i += 2;
        }

        svg.lines(
            &b.title,
            r.mid_x(),
            r.y + Self::HEADER_PAD_Y,
            "middle",
            FONT_SIZE,
            true,
            Some(st.color.as_deref().unwrap_or(&theme.text)),
        );
        if rows > 0 {
            svg.line(
                EmMermaidPoint {
                    x: r.x,
                    y: header.max_y(),
                },
                EmMermaidPoint {
                    x: r.max_x(),
                    y: header.max_y(),
                },
                stroke,
                1.0,
                None,
            );
        }

        for (idx, a) in e.attributes.iter().enumerate() {
            let y = header.max_y() + row_h * (idx as f64 + 0.5);
            let mut x = r.x + Self::CELL_PAD_X;
            for &(c, w) in &b.columns {
                let fill = match c {
                    EmErColumn::Type | EmErColumn::Comment => &theme.muted,
                    EmErColumn::Name => &theme.text,
                    EmErColumn::Keys => stroke,
                };
                svg.text(
                    &Self::cell(c, a),
                    x,
                    y,
                    "start",
                    Self::ROW_SIZE,
                    c == EmErColumn::Keys,
                    c == EmErColumn::Comment,
                    false,
                    Some(fill),
                );
                x += w + Self::COLUMN_GAP;
            }
        }

        svg.add(
            "rect",
            &[
                ("x", Some(svg_num(r.x))),
                ("y", Some(svg_num(r.y))),
                ("width", Some(svg_num(r.width))),
                ("height", Some(svg_num(r.height))),
                ("rx", Some(svg_num(Self::CORNER))),
                ("fill", Some("none".to_string())),
                ("stroke", Some(stroke.to_string())),
                (
                    "stroke-width",
                    Some(svg_num(st.stroke_width.unwrap_or(1.5))),
                ),
                ("stroke-dasharray", st.dash.clone()),
            ],
        );
    }
}
