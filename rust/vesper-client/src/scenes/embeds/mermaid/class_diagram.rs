//! `classDiagram` / `classDiagram-v2` parser, layout-input builder, cardinality placement, and SVG renderer.

use std::collections::{HashMap, HashSet, VecDeque};

use super::scan::{EmMermaidLine, EmMermaidSource, first_word, keyword, split_top_level};
use super::shapes::PAD_X;
use super::state::description_colon;
use super::svg::{
    FONT_SIZE, MermaidMarker, MermaidStyle, SMALL_SIZE, SvgBuilder, collapse, decode_entities,
    label_lines, line_height, lines_width, rounded_path, svg_num, text_width, unquote, wrap_lines,
};
use super::{
    EmGraphCluster, EmGraphDirection, EmGraphEdge, EmGraphInput, EmGraphLayout, EmGraphNode,
    EmMermaidDrawing, EmMermaidError, EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme,
    MAX_EDGES, MAX_NODES,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmClassMember {
    pub text: String,
    pub is_abstract: bool,
    pub is_static: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EmClassEnd {
    None,
    Inheritance,
    Composition,
    Aggregation,
    Arrow,
    Lollipop,
}

impl EmClassEnd {
    fn marker(self) -> Option<MermaidMarker> {
        match self {
            Self::None => None,
            Self::Inheritance => Some(MermaidMarker::Triangle),
            Self::Composition => Some(MermaidMarker::DiamondFilled),
            Self::Aggregation => Some(MermaidMarker::DiamondHollow),
            Self::Arrow => Some(MermaidMarker::OpenArrow),
            Self::Lollipop => Some(MermaidMarker::Circle),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmClassRelation {
    pub from: String,
    pub to: String,
    pub from_end: EmClassEnd,
    pub to_end: EmClassEnd,
    pub dashed: bool,
    pub from_cardinality: Option<String>,
    pub to_cardinality: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmClassBox {
    pub id: String,
    pub label: Option<String>,
    pub generic: Option<String>,
    pub annotations: Vec<String>,
    pub attributes: Vec<EmClassMember>,
    pub methods: Vec<EmClassMember>,
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmClassParsed {
    pub boxes: Vec<EmClassBox>,
    pub relations: Vec<EmClassRelation>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EmClassCardinalityCandidates {
    pub lines: Vec<String>,
    pub rects: Vec<EmMermaidRect>,
}

#[derive(Debug, Clone)]
pub struct ClassBox {
    pub id: String,
    pub label: Option<String>,
    pub generic: Option<String>,
    pub annotations: Vec<String>,
    pub attributes: Vec<EmClassMember>,
    pub methods: Vec<EmClassMember>,
    pub namespace: Option<String>,
    pub classes: Vec<String>,
    pub style: MermaidStyle,
}

#[derive(Debug, Clone)]
pub struct ClassNote {
    pub id: String,
    pub target: Option<String>,
    pub text: String,
}

struct ClassReference {
    id: String,
    generic: Option<String>,
    label: Option<String>,
    css_class: Option<String>,
}

struct RelationOp {
    start: usize,
    line_start: usize,
    end: usize,
    from_end: EmClassEnd,
    to_end: EmClassEnd,
    dashed: bool,
}

#[derive(Debug, Clone)]
pub struct MermaidClass {
    pub direction: EmGraphDirection,
    pub boxes: HashMap<String, ClassBox>,
    pub order: Vec<String>,
    pub namespaces: Vec<String>,
    pub namespace_parent: HashMap<String, String>,
    pub relations: Vec<EmClassRelation>,
    pub notes: Vec<ClassNote>,
    pub class_defs: HashMap<String, MermaidStyle>,
}

impl Default for MermaidClass {
    fn default() -> Self {
        Self {
            direction: EmGraphDirection::Down,
            boxes: HashMap::new(),
            order: Vec::new(),
            namespaces: Vec::new(),
            namespace_parent: HashMap::new(),
            relations: Vec::new(),
            notes: Vec::new(),
            class_defs: HashMap::new(),
        }
    }
}

impl MermaidClass {
    const MIN_WIDTH: f64 = 96.0;
    const HEADER_PAD: f64 = 8.0;
    const COMPARTMENT_PAD: f64 = 6.0;
    const EMPTY_COMPARTMENT: f64 = 10.0;
    const NOTE_WIDTH: f64 = 200.0;
    const CARDINALITY_SIZE: f64 = SMALL_SIZE;

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut c = Self::default();
        let mut ns_stack: Vec<(String, i64)> = Vec::new();
        let mut body: Option<(String, i64)> = None;
        let mut skipping_block = false;
        let mut stmts: VecDeque<EmMermaidLine> = VecDeque::new();
        let mut pending: VecDeque<EmMermaidLine> = VecDeque::new();
        let header = doc
            .header_rest
            .trim_matches(|ch: char| ch == ';' || ch == ' ' || ch == '\t');
        if !header.is_empty() {
            pending.push_back(EmMermaidLine {
                number: doc.header_line,
                text: header.to_string(),
            });
        }
        pending.extend(doc.lines.iter().cloned());

        loop {
            let stmt = if let Some(st) = stmts.pop_front() {
                st
            } else if let Some(next) = pending.pop_front() {
                if body.is_some() {
                    next
                } else {
                    for piece in split_top_level(&next.text, &[';']) {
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
            if let Some((open_id, _)) = body.clone() {
                let mut member = t;
                let closes = member.ends_with('}');
                if closes {
                    member = member[..member.len() - 1].trim();
                }
                if !member.is_empty() {
                    c.add_member(member, &open_id);
                }
                if closes {
                    body = None;
                }
                continue;
            }
            if skipping_block {
                if t.contains('}') {
                    skipping_block = false;
                }
                continue;
            }
            let namespace = ns_stack.last().map(|(n, _)| n.clone());
            if t == "}" {
                if ns_stack.pop().is_none() {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "\"}\" without a class or namespace".into(),
                    });
                }
                continue;
            }
            if let Some(rest) = keyword(t, "direction") {
                if let Some(d) = EmGraphDirection::from_mermaid(&rest) {
                    c.direction = d;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "classDef") {
                let (names, css) = first_word(&rest);
                let style = MermaidStyle::parse_css(&css);
                for n in names.split(',').filter(|x| !x.is_empty()) {
                    c.class_defs.insert(n.to_string(), style.clone());
                }
                continue;
            }
            if let Some(rest) = keyword(t, "cssClass") {
                c.parse_css_class(&rest, stmt.number, namespace.as_deref())?;
                continue;
            }
            if let Some(rest) = keyword(t, "style") {
                let (id, css) = first_word(&rest);
                if id.is_empty() {
                    continue;
                }
                c.touch(&id, namespace.as_deref());
                let parsed = MermaidStyle::parse_css(&css);
                if let Some(b) = c.boxes.get_mut(&id) {
                    b.style = parsed.merged_over(&b.style);
                }
                continue;
            }
            let interaction = ["click", "link", "callback"]
                .iter()
                .any(|kw| keyword(t, kw).is_some())
                && Self::find_relation(t).is_none()
                && description_colon(t).is_none();
            if t.starts_with("accTitle") || t.starts_with("accDescr") || interaction {
                if t.starts_with("accDescr") && t.contains('{') && !t.contains('}') {
                    skipping_block = true;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "namespace") {
                let Some(stripped) = rest.strip_suffix('{') else {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "expected namespace Name {".into(),
                    });
                };
                let name = stripped.trim().to_string();
                if name.is_empty() || name.contains(' ') {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "expected namespace Name {".into(),
                    });
                }
                if !c.namespaces.contains(&name) {
                    c.namespaces.push(name.clone());
                    if let Some(ns) = namespace {
                        c.namespace_parent.insert(name.clone(), ns);
                    }
                }
                ns_stack.push((name, stmt.number));
                continue;
            }
            if let Some(rest) = keyword(t, "note") {
                c.parse_note(&rest, stmt.number, namespace.as_deref())?;
                continue;
            }
            if let Some(rest) = keyword(t, "class") {
                if let Some(id) =
                    c.parse_class_declaration(&rest, stmt.number, namespace.as_deref())?
                {
                    body = Some((id, stmt.number));
                }
                continue;
            }
            if t.starts_with("<<") {
                c.parse_annotation(t, stmt.number, namespace.as_deref())?;
                continue;
            }
            let colon = description_colon(t);
            if let Some(op) = Self::find_relation(t)
                && colon.is_none_or(|col| col > op.line_start)
            {
                c.parse_relation(t, &op, stmt.number, namespace.as_deref())?;
                continue;
            }
            if let Some(col) = colon {
                let r = Self::reference(&t[..col], stmt.number)?;
                let id = r.id.clone();
                c.declare(r, namespace.as_deref());
                let member = t[col + 1..].trim();
                if !member.is_empty() {
                    c.add_member(member, &id);
                }
                continue;
            }
            if t.contains(' ') {
                return Err(EmMermaidError::Syntax {
                    line: stmt.number,
                    message: "expected a class, a member or a relation like A <|-- B".into(),
                });
            }
            let r = Self::reference(t, stmt.number)?;
            c.declare(r, namespace.as_deref());
        }

        if let Some((open_id, line)) = body {
            return Err(EmMermaidError::Syntax {
                line,
                message: format!("class \"{open_id}\" isn't closed with }}"),
            });
        }
        if let Some((name, line)) = ns_stack.last() {
            return Err(EmMermaidError::Syntax {
                line: *line,
                message: format!("namespace \"{name}\" isn't closed with }}"),
            });
        }
        if c.boxes.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "the diagram has no classes".into(),
            });
        }
        if c.boxes.len() + c.namespaces.len() + c.notes.len() > MAX_NODES
            || c.relations.len() + c.notes.len() > MAX_EDGES
        {
            return Err(EmMermaidError::TooLarge);
        }
        Ok(c)
    }

    fn is_valid_id(s: &str) -> bool {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    }

    fn reference(s: &str, line: i64) -> Result<ClassReference, EmMermaidError> {
        let mut t = s.trim();
        let mut css_class = None;
        if let Some((head, cls)) = t.split_once(":::") {
            let cls = cls.trim();
            if !cls.is_empty() {
                css_class = Some(cls.to_string());
            }
            t = head.trim();
        }
        let mut label = None;
        if t.ends_with(']')
            && let Some(open) = t.find('[')
        {
            label = Some(unquote(&t[open + 1..t.len() - 1]));
            t = t[..open].trim();
        }
        if t.len() >= 2 && t.starts_with('`') && t.ends_with('`') {
            let id = &t[1..t.len() - 1];
            if id.trim().is_empty() {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "expected a class".into(),
                });
            }
            return Ok(ClassReference {
                id: id.to_string(),
                generic: None,
                label,
                css_class,
            });
        }
        let mut generic = None;
        if let Some(first) = t.find('~') {
            if let Some(last) = t.rfind('~')
                && last > first
            {
                generic = Some(t[first + 1..last].to_string());
            }
            t = &t[..first];
        }
        if !Self::is_valid_id(t) {
            let preview: String = t.chars().take(24).collect();
            return Err(EmMermaidError::Syntax {
                line,
                message: if t.is_empty() {
                    "expected a class".into()
                } else {
                    format!("\"{preview}\" isn't a class name")
                },
            });
        }
        Ok(ClassReference {
            id: t.to_string(),
            generic,
            label,
            css_class,
        })
    }

    fn touch(&mut self, id: &str, namespace: Option<&str>) {
        if self.boxes.contains_key(id) {
            return;
        }
        self.boxes.insert(
            id.to_string(),
            ClassBox {
                id: id.to_string(),
                label: None,
                generic: None,
                annotations: Vec::new(),
                attributes: Vec::new(),
                methods: Vec::new(),
                namespace: namespace.map(ToOwned::to_owned),
                classes: Vec::new(),
                style: MermaidStyle::default(),
            },
        );
        self.order.push(id.to_string());
    }

    fn declare(&mut self, r: ClassReference, namespace: Option<&str>) {
        self.touch(&r.id, namespace);
        if let Some(b) = self.boxes.get_mut(&r.id) {
            if let Some(g) = r.generic {
                b.generic = Some(g);
            }
            if let Some(l) = r.label {
                b.label = Some(l);
            }
            if let Some(cls) = r.css_class {
                b.classes.push(cls);
            }
        }
    }

    fn parse_class_declaration(
        &mut self,
        rest: &str,
        line: i64,
        namespace: Option<&str>,
    ) -> Result<Option<String>, EmMermaidError> {
        let (head, inline) = match rest.find('{') {
            Some(brace) => (&rest[..brace], Some(rest[brace + 1..].trim())),
            None => (rest, None),
        };
        let r = Self::reference(head, line)?;
        let id = r.id.clone();
        self.declare(r, namespace);
        let Some(mut body) = inline else {
            return Ok(None);
        };
        let closes = body.ends_with('}');
        if closes {
            body = body[..body.len() - 1].trim();
        }
        if !body.is_empty() {
            self.add_member(body, &id);
        }
        Ok(if closes { None } else { Some(id) })
    }

    fn parse_annotation(
        &mut self,
        t: &str,
        line: i64,
        namespace: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let Some(close) = t.find(">>") else {
            return Err(EmMermaidError::Syntax {
                line,
                message: "an annotation isn't closed with >>".into(),
            });
        };
        let name = t[2..close].trim().to_string();
        let target = t[close + 2..].trim();
        if target.is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected <<annotation>> ClassName".into(),
            });
        }
        let r = Self::reference(target, line)?;
        let id = r.id.clone();
        self.declare(r, namespace);
        if !name.is_empty()
            && let Some(b) = self.boxes.get_mut(&id)
        {
            b.annotations.push(name);
        }
        Ok(())
    }

    fn parse_css_class(
        &mut self,
        rest: &str,
        line: i64,
        namespace: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let (ids, cls) = if let Some(after_open) = rest.strip_prefix('"') {
            let Some(close) = after_open.find('"') else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "a quoted class list isn't closed".into(),
                });
            };
            (
                after_open[..close].to_string(),
                after_open[close + 1..].trim().to_string(),
            )
        } else {
            first_word(rest)
        };
        if cls.is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected cssClass \"A,B\" styleName".into(),
            });
        }
        for id in ids.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            self.touch(id, namespace);
            if let Some(b) = self.boxes.get_mut(id) {
                b.classes.push(cls.clone());
            }
        }
        Ok(())
    }

    fn parse_note(
        &mut self,
        rest: &str,
        line: i64,
        namespace: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let mut target = None;
        let mut text = rest.to_string();
        if let Some(r) = keyword(rest, "for") {
            let (id, after) = first_word(&r);
            let rf = Self::reference(&id, line)?;
            self.touch(&rf.id, namespace);
            target = Some(rf.id);
            text = after;
        }
        if text.len() < 2 || !text.starts_with('"') || !text.ends_with('"') {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected note \"text\" or note for Class \"text\"".into(),
            });
        }
        let body = unquote(&text).replace("\\n", "<br>");
        self.notes.push(ClassNote {
            id: format!("\u{1F}note\u{1F}{}", self.notes.len()),
            target,
            text: body,
        });
        Ok(())
    }

    fn add_member(&mut self, raw: &str, id: &str) {
        let t = raw.trim();
        if t.starts_with("<<") && t.ends_with(">>") && t.len() > 4 {
            let ann = t[2..t.len() - 2].trim().to_string();
            if let Some(b) = self.boxes.get_mut(id) {
                b.annotations.push(ann);
            }
            return;
        }
        let m = Self::parse_member(t);
        if let Some(b) = self.boxes.get_mut(id) {
            if t.contains('(') {
                b.methods.push(m);
            } else {
                b.attributes.push(m);
            }
        }
    }

    pub fn parse_member(raw: &str) -> EmClassMember {
        let mut t = collapse(&decode_entities(raw));
        let mut is_static = false;
        let mut is_abstract = false;
        if t.ends_with('$') {
            is_static = true;
            t.pop();
        } else if t.ends_with('*') {
            is_abstract = true;
            t.pop();
        }
        let mut t = t.trim();
        let mut visibility = "";
        if let Some(first) = t.chars().next()
            && matches!(first, '+' | '-' | '#' | '~')
        {
            visibility = &t[..1];
            t = &t[1..];
        }
        let text = if let (Some(open), Some(close)) = (t.find('('), t.rfind(')')) {
            if close > open {
                let name = &t[..open];
                let params = &t[open + 1..close];
                let mut ret = t[close + 1..].trim();
                if let Some(rest) = ret.strip_prefix('$') {
                    is_static = true;
                    ret = rest.trim();
                } else if let Some(rest) = ret.strip_prefix('*') {
                    is_abstract = true;
                    ret = rest.trim();
                }
                let ret_part = if ret.is_empty() {
                    String::new()
                } else {
                    format!(" : {}", Self::generics(ret))
                };
                format!(
                    "{visibility}{}({}){ret_part}",
                    Self::generics(name),
                    Self::generics(params)
                )
            } else {
                format!("{visibility}{}", Self::generics(t))
            }
        } else {
            format!("{visibility}{}", Self::generics(t))
        };
        EmClassMember {
            text,
            is_abstract,
            is_static,
        }
    }

    pub fn generics(s: &str) -> String {
        if !s.contains('~') {
            return s.to_string();
        }
        let chars: Vec<char> = s.chars().collect();
        let mut out = String::with_capacity(s.len());
        let mut depth = 0usize;
        for (i, &ch) in chars.iter().enumerate() {
            if ch != '~' {
                out.push(ch);
                continue;
            }
            let next = chars.get(i + 1).copied();
            let opens = next.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '?');
            if opens {
                out.push('<');
                depth += 1;
            } else if depth > 0 {
                out.push('>');
                depth -= 1;
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn find_relation(t: &str) -> Option<RelationOp> {
        let char_indices: Vec<(usize, char)> = t.char_indices().collect();
        let chars: Vec<char> = char_indices.iter().map(|&(_, c)| c).collect();
        let mut quoted = false;
        let mut ticked = false;
        let mut i = 0usize;
        while i + 1 < chars.len() {
            let ch = chars[i];
            if ch == '"' && !ticked {
                quoted = !quoted;
            }
            if ch == '`' && !quoted {
                ticked = !ticked;
            }
            if quoted || ticked || !(ch == '-' || ch == '.') || chars[i + 1] != ch {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < chars.len() && chars[j] == ch {
                j += 1;
            }
            let separates = |k: isize| -> bool {
                k < 0
                    || (k as usize) >= chars.len()
                    || matches!(chars[k as usize], ' ' | '\t' | '"')
            };
            let mut start = i;
            let mut from_end = EmClassEnd::None;
            if i >= 2 && chars[i - 2] == '<' && chars[i - 1] == '|' {
                from_end = EmClassEnd::Inheritance;
                start = i - 2;
            } else if i >= 2 && chars[i - 2] == '(' && chars[i - 1] == ')' {
                from_end = EmClassEnd::Lollipop;
                start = i - 2;
            } else if i >= 1 && chars[i - 1] == '*' {
                from_end = EmClassEnd::Composition;
                start = i - 1;
            } else if i >= 1 && chars[i - 1] == '<' {
                from_end = EmClassEnd::Arrow;
                start = i - 1;
            } else if i >= 1 && chars[i - 1] == 'o' && separates(i as isize - 2) {
                from_end = EmClassEnd::Aggregation;
                start = i - 1;
            }
            let mut end = j;
            let mut to_end = EmClassEnd::None;
            if j + 1 < chars.len() && chars[j] == '|' && chars[j + 1] == '>' {
                to_end = EmClassEnd::Inheritance;
                end = j + 2;
            } else if j + 1 < chars.len() && chars[j] == '(' && chars[j + 1] == ')' {
                to_end = EmClassEnd::Lollipop;
                end = j + 2;
            } else if j < chars.len() && chars[j] == '*' {
                to_end = EmClassEnd::Composition;
                end = j + 1;
            } else if j < chars.len() && chars[j] == '>' {
                to_end = EmClassEnd::Arrow;
                end = j + 1;
            } else if j < chars.len() && chars[j] == 'o' && separates(j as isize + 1) {
                to_end = EmClassEnd::Aggregation;
                end = j + 1;
            }
            let byte_pos = |k: usize| {
                if k < char_indices.len() {
                    char_indices[k].0
                } else {
                    t.len()
                }
            };
            return Some(RelationOp {
                start: byte_pos(start),
                line_start: byte_pos(i),
                end: byte_pos(end),
                from_end,
                to_end,
                dashed: ch == '.',
            });
        }
        None
    }

    fn parse_relation(
        &mut self,
        t: &str,
        op: &RelationOp,
        line: i64,
        namespace: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let mut lhs = t[..op.start].trim();
        let mut rhs = &t[op.end..];
        let mut label: Option<String> = None;
        if let Some(colon) = description_colon(rhs) {
            let l = rhs[colon + 1..].trim();
            if !l.is_empty() {
                label = Some(l.to_string());
            }
            rhs = &rhs[..colon];
        }
        rhs = rhs.trim();

        let mut from_card = None;
        let mut to_card = None;
        if let Some(before_close) = lhs.strip_suffix('"')
            && let Some(open) = before_close.rfind('"')
        {
            let c = before_close[open + 1..].trim();
            if !c.is_empty() {
                from_card = Some(c.to_string());
            }
            lhs = before_close[..open].trim();
        }
        if let Some(after_open) = rhs.strip_prefix('"')
            && let Some(close) = after_open.find('"')
        {
            let c = after_open[..close].trim();
            if !c.is_empty() {
                to_card = Some(c.to_string());
            }
            rhs = after_open[close + 1..].trim();
        }
        if lhs.is_empty() || rhs.is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a relation needs a class on both ends".into(),
            });
        }
        let a = Self::reference(lhs, line)?;
        let b = Self::reference(rhs, line)?;
        let from = a.id.clone();
        let to = b.id.clone();
        self.declare(a, namespace);
        self.declare(b, namespace);
        self.relations.push(EmClassRelation {
            from,
            to,
            from_end: op.from_end,
            to_end: op.to_end,
            dashed: op.dashed,
            from_cardinality: from_card,
            to_cardinality: to_card,
            label,
        });
        Ok(())
    }

    fn style(&self, b: &ClassBox) -> MermaidStyle {
        let mut out = self.class_defs.get("default").cloned().unwrap_or_default();
        for cls in &b.classes {
            if let Some(d) = self.class_defs.get(cls) {
                out = d.merged_over(&out);
            }
        }
        b.style.merged_over(&out)
    }

    fn name_lines(b: &ClassBox) -> Vec<String> {
        let mut name = b.label.clone().unwrap_or_else(|| b.id.clone());
        if let Some(g) = &b.generic {
            name.push_str(&format!("~{g}~"));
        }
        let lines: Vec<String> = label_lines(&name)
            .into_iter()
            .map(|l| Self::generics(&l))
            .collect();
        wrap_lines(&lines, 320.0, FONT_SIZE, true)
    }

    fn annotation_lines(b: &ClassBox) -> Vec<String> {
        b.annotations
            .iter()
            .map(|a| format!("«{}»", collapse(a)))
            .collect()
    }

    fn compartment_height(members: &[EmClassMember]) -> f64 {
        if members.is_empty() {
            Self::EMPTY_COMPARTMENT
        } else {
            line_height(FONT_SIZE) * members.len() as f64 + Self::COMPARTMENT_PAD * 2.0
        }
    }

    fn header_height(b: &ClassBox) -> f64 {
        Self::HEADER_PAD * 2.0
            + line_height(SMALL_SIZE) * b.annotations.len() as f64
            + line_height(FONT_SIZE) * Self::name_lines(b).len() as f64
    }

    fn box_size(b: &ClassBox) -> EmMermaidSize {
        let member_width = b
            .attributes
            .iter()
            .chain(b.methods.iter())
            .map(|m| text_width(&m.text, FONT_SIZE, false, m.is_abstract))
            .fold(0.0, f64::max);
        let w = lines_width(&Self::name_lines(b), FONT_SIZE, true)
            .max(lines_width(&Self::annotation_lines(b), SMALL_SIZE, false))
            .max(member_width)
            + PAD_X * 2.0;
        let h = Self::header_height(b)
            + Self::compartment_height(&b.attributes)
            + Self::compartment_height(&b.methods);
        EmMermaidSize {
            width: w.max(Self::MIN_WIDTH),
            height: h,
        }
    }

    fn note_lines(n: &ClassNote) -> Vec<String> {
        wrap_lines(&label_lines(&n.text), Self::NOTE_WIDTH, FONT_SIZE, false)
    }

    fn note_size(n: &ClassNote) -> EmMermaidSize {
        let lines = Self::note_lines(n);
        EmMermaidSize {
            width: lines_width(&lines, FONT_SIZE, false) + 20.0,
            height: line_height(FONT_SIZE) * lines.len() as f64 + 14.0,
        }
    }

    fn cluster_id(ns: &str) -> String {
        format!("\u{1F}ns\u{1F}{ns}")
    }

    pub fn graph_input(&self) -> EmGraphInput {
        let mut input = EmGraphInput::new(self.direction);
        let lh = line_height(FONT_SIZE);
        let has_cardinalities = self
            .relations
            .iter()
            .any(|r| r.from_cardinality.is_some() || r.to_cardinality.is_some());
        if has_cardinalities {
            input.layer_spacing = 64.0;
        }
        let title_line = lh + 12.0;
        let title_band = title_line
            + if has_cardinalities {
                line_height(Self::CARDINALITY_SIZE) + 6.0
            } else {
                0.0
            };

        let mut added: HashSet<String> = HashSet::new();
        fn add_ns(
            ns: &str,
            ns_parent: &HashMap<String, String>,
            added: &mut HashSet<String>,
            input: &mut EmGraphInput,
            title_band: f64,
        ) {
            if added.contains(ns) {
                return;
            }
            added.insert(ns.to_string());
            if let Some(p) = ns_parent.get(ns) {
                add_ns(p, ns_parent, added, input, title_band);
            }
            input.add_cluster(EmGraphCluster {
                id: MermaidClass::cluster_id(ns),
                parent: ns_parent.get(ns).map(|p| MermaidClass::cluster_id(p)),
                header: title_band,
                min_width: text_width(ns, FONT_SIZE, true, false) + 32.0,
                seq: 0,
            });
        }

        for id in &self.order {
            let Some(b) = self.boxes.get(id) else {
                continue;
            };
            if let Some(ns) = b.namespace.as_deref() {
                add_ns(
                    ns,
                    &self.namespace_parent,
                    &mut added,
                    &mut input,
                    title_band,
                );
            }
            input.add_node(EmGraphNode {
                id: id.clone(),
                size: Self::box_size(b),
                parent: b.namespace.as_deref().map(Self::cluster_id),
                seq: 0,
            });
        }
        for n in &self.notes {
            let parent = n
                .target
                .as_deref()
                .and_then(|t| self.boxes.get(t))
                .and_then(|b| b.namespace.as_deref())
                .map(Self::cluster_id);
            input.add_node(EmGraphNode {
                id: n.id.clone(),
                size: Self::note_size(n),
                parent,
                seq: 0,
            });
        }
        for (i, r) in self.relations.iter().enumerate() {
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
        for (i, n) in self.notes.iter().enumerate() {
            if let Some(target) = &n.target {
                input.edges.push(EmGraphEdge {
                    id: format!("n{i}"),
                    source: n.id.clone(),
                    target: target.clone(),
                    label: None,
                });
            }
        }
        input
    }

    pub fn cardinality_candidates(
        text: &str,
        pts: &[EmMermaidPoint],
        at_end: bool,
    ) -> EmClassCardinalityCandidates {
        let lines = label_lines(text);
        let w = lines_width(&lines, Self::CARDINALITY_SIZE, false) + 8.0;
        let h = line_height(Self::CARDINALITY_SIZE) * lines.len() as f64 + 2.0;
        let ordered: Vec<EmMermaidPoint> = if at_end {
            pts.iter().rev().copied().collect()
        } else {
            pts.to_vec()
        };
        let p = ordered[0];
        let q = ordered
            .iter()
            .skip(1)
            .find(|&&pt| pt != p)
            .copied()
            .unwrap_or(p);
        let len = (q.x - p.x).hypot(q.y - p.y).max(0.001);
        let dx = (q.x - p.x) / len;
        let dy = (q.y - p.y) / len;
        let vertical = dy.abs() >= dx.abs();
        let near = 3.0 + if vertical { h / 2.0 } else { w / 2.0 };
        let far = near + if vertical { h } else { w } + 4.0;
        let mut rects = Vec::with_capacity(4);
        for along in [near, far] {
            for side in [1.0, -1.0] {
                let (cx, cy) = if vertical {
                    (p.x + side * (11.0 + w / 2.0), p.y + dy * along)
                } else {
                    (p.x + dx * along, p.y - side * (11.0 + h / 2.0))
                };
                rects.push(EmMermaidRect {
                    x: cx - w / 2.0,
                    y: cy - h / 2.0,
                    width: w,
                    height: h,
                });
            }
        }
        EmClassCardinalityCandidates { lines, rects }
    }

    fn polyline_intersects(pts: &[EmMermaidPoint], r: EmMermaidRect) -> bool {
        pts.windows(2).any(|w| {
            let (a, b) = (w[0], w[1]);
            let seg = EmMermaidRect {
                x: a.x.min(b.x) - 1.0,
                y: a.y.min(b.y) - 1.0,
                width: (b.x - a.x).abs() + 2.0,
                height: (b.y - a.y).abs() + 2.0,
            };
            seg.intersects(r)
        })
    }

    pub fn draw_with_layout(
        &self,
        layout: &EmGraphLayout,
        theme: &EmMermaidTheme,
        title: Option<&str>,
    ) -> EmMermaidDrawing {
        let lh = line_height(FONT_SIZE);
        let title_line = lh + 12.0;
        let node_map = layout.node_map();
        let cluster_map = layout.cluster_map();
        let edge_map = layout.edge_map();
        let label_map = layout.label_map();

        let mut obstacles: Vec<EmMermaidRect> = node_map
            .values()
            .copied()
            .chain(label_map.values().copied())
            .collect();
        for ns in &self.namespaces {
            if let Some(&r) = cluster_map.get(Self::cluster_id(ns).as_str()) {
                obstacles.push(EmMermaidRect {
                    x: r.x,
                    y: r.y,
                    width: r.width,
                    height: title_line,
                });
            }
        }
        let mut routes: Vec<(String, &[EmMermaidPoint])> = Vec::new();
        for (i, r) in self.relations.iter().enumerate() {
            let key = format!("e{i}");
            if let Some(&pts) = edge_map.get(key.as_str())
                && pts.len() >= 2
            {
                routes.push((key, pts));
                if r.from_end != EmClassEnd::None {
                    let p = pts[0];
                    obstacles.push(EmMermaidRect {
                        x: p.x - 10.0,
                        y: p.y - 10.0,
                        width: 20.0,
                        height: 20.0,
                    });
                }
                if r.to_end != EmClassEnd::None {
                    let p = pts[pts.len() - 1];
                    obstacles.push(EmMermaidRect {
                        x: p.x - 10.0,
                        y: p.y - 10.0,
                        width: 20.0,
                        height: 20.0,
                    });
                }
            }
        }
        for i in 0..self.notes.len() {
            let key = format!("n{i}");
            if let Some(&pts) = edge_map.get(key.as_str())
                && pts.len() >= 2
            {
                routes.push((key, pts));
            }
        }

        let mut cardinalities: Vec<(Vec<String>, EmMermaidRect)> = Vec::new();
        for (i, r) in self.relations.iter().enumerate() {
            let key = format!("e{i}");
            let Some(&pts) = edge_map.get(key.as_str()) else {
                continue;
            };
            if pts.len() < 2 {
                continue;
            }
            for (card_opt, at_end) in [(&r.from_cardinality, false), (&r.to_cardinality, true)] {
                let Some(text) = card_opt.as_deref() else {
                    continue;
                };
                let cands = Self::cardinality_candidates(text, pts, at_end);
                let hits = |c: EmMermaidRect| -> usize {
                    obstacles.iter().filter(|o| o.intersects(c)).count()
                        + routes
                            .iter()
                            .filter(|(rid, rpts)| {
                                rid.as_str() != key.as_str() && Self::polyline_intersects(rpts, c)
                            })
                            .count()
                };
                let rect = cands
                    .rects
                    .iter()
                    .copied()
                    .find(|&c| hits(c) == 0)
                    .or_else(|| cands.rects.iter().copied().min_by_key(|&c| hits(c)))
                    .unwrap_or(cands.rects[0]);
                cardinalities.push((cands.lines, rect));
                obstacles.push(rect);
            }
        }

        let content = cardinalities.iter().fold(
            EmMermaidRect {
                x: 0.0,
                y: 0.0,
                width: layout.size.width,
                height: layout.size.height,
            },
            |acc, (_, r)| acc.union(*r),
        );

        let mut svg = SvgBuilder::new(theme.clone());
        let size = svg.begin_diagram(
            EmMermaidSize {
                width: content.width,
                height: content.height,
            },
            title,
            16.0,
        );
        let shifted = content.x < 0.0 || content.y < 0.0;
        if shifted {
            svg.open(
                "g",
                &[(
                    "transform",
                    Some(format!(
                        "translate({} {})",
                        svg_num(-content.x),
                        svg_num(-content.y)
                    )),
                )],
            );
        }

        let depth_of = |ns: &str| -> usize {
            let mut d = 0;
            let mut p = self.namespace_parent.get(ns).map(String::as_str);
            while let Some(q) = p {
                if d >= 64 {
                    break;
                }
                d += 1;
                p = self.namespace_parent.get(q).map(String::as_str);
            }
            d
        };
        let mut sorted_ns: Vec<&String> = self.namespaces.iter().collect();
        sorted_ns.sort_by(|a, b| (depth_of(a), a.as_str()).cmp(&(depth_of(b), b.as_str())));
        for ns in sorted_ns {
            let cid = Self::cluster_id(ns);
            let Some(&r) = cluster_map.get(cid.as_str()) else {
                continue;
            };
            svg.rect(
                r,
                6.0,
                &theme.cluster_fill,
                Some(&theme.cluster_stroke),
                Some(1.0),
                None,
                None,
            );
            svg.text(
                ns,
                r.mid_x(),
                r.y + 6.0 + lh / 2.0,
                "middle",
                FONT_SIZE,
                true,
                false,
                false,
                None,
            );
        }

        for (i, r) in self.relations.iter().enumerate() {
            let key = format!("e{i}");
            let Some(&pts) = edge_map.get(key.as_str()) else {
                continue;
            };
            if pts.len() < 2 {
                continue;
            }
            svg.edge(
                pts,
                &theme.line,
                1.5,
                r.dashed.then_some("6 4"),
                r.from_end.marker(),
                r.to_end.marker(),
            );
        }
        for i in 0..self.notes.len() {
            let key = format!("n{i}");
            let Some(&pts) = edge_map.get(key.as_str()) else {
                continue;
            };
            if pts.len() < 2 {
                continue;
            }
            svg.path(
                &rounded_path(pts, 6.0),
                "none",
                Some(&theme.note_stroke),
                Some(1.0),
                Some("3 3"),
                None,
                None,
            );
        }

        let mut frames = Vec::new();
        for id in &self.order {
            let (Some(b), Some(&r)) = (self.boxes.get(id), node_map.get(id.as_str())) else {
                continue;
            };
            self.draw_box(&mut svg, b, r, theme);
            frames.push(r);
        }
        for n in &self.notes {
            let Some(&r) = node_map.get(n.id.as_str()) else {
                continue;
            };
            svg.rect(
                r,
                2.0,
                &theme.note_fill,
                Some(&theme.note_stroke),
                Some(1.0),
                None,
                None,
            );
            let lines = Self::note_lines(n);
            svg.lines(
                &lines,
                r.mid_x(),
                r.mid_y() - lh * lines.len() as f64 / 2.0,
                "middle",
                FONT_SIZE,
                false,
                None,
            );
            frames.push(r);
        }

        for (i, r) in self.relations.iter().enumerate() {
            let Some(label) = r.label.as_deref() else {
                continue;
            };
            let key = format!("e{i}");
            let Some(&rect) = label_map.get(key.as_str()) else {
                continue;
            };
            let lines = wrap_lines(&label_lines(label), 200.0, FONT_SIZE, false);
            svg.edge_label(&lines, rect, None, FONT_SIZE);
        }
        for (lines, rect) in cardinalities {
            svg.edge_label(&lines, rect, None, Self::CARDINALITY_SIZE);
        }
        if shifted {
            svg.close("g");
        }
        svg.end_diagram();

        EmMermaidDrawing {
            svg: svg.document(size, title),
            node_frames: frames,
            texts: svg.texts,
        }
    }

    fn draw_box(
        &self,
        svg: &mut SvgBuilder,
        b: &ClassBox,
        r: EmMermaidRect,
        theme: &EmMermaidTheme,
    ) {
        let st = self.style(b);
        let lh = line_height(FONT_SIZE);
        let slh = line_height(SMALL_SIZE);
        let stroke = st.stroke.as_deref().unwrap_or(&theme.node_stroke);
        svg.rect(
            r,
            3.0,
            st.fill.as_deref().unwrap_or(&theme.node_fill),
            Some(stroke),
            Some(st.stroke_width.unwrap_or(1.5)),
            st.dash.as_deref(),
            None,
        );
        let mut y = r.y + Self::HEADER_PAD;
        for a in Self::annotation_lines(b) {
            svg.text(
                &a,
                r.mid_x(),
                y + slh / 2.0,
                "middle",
                SMALL_SIZE,
                false,
                false,
                false,
                st.color.as_deref(),
            );
            y += slh;
        }
        for line in Self::name_lines(b) {
            svg.text(
                &line,
                r.mid_x(),
                y + lh / 2.0,
                "middle",
                FONT_SIZE,
                true,
                false,
                false,
                st.color.as_deref(),
            );
            y += lh;
        }
        y += Self::HEADER_PAD;
        for members in [&b.attributes, &b.methods] {
            svg.line(
                EmMermaidPoint { x: r.x, y },
                EmMermaidPoint { x: r.max_x(), y },
                stroke,
                1.0,
                None,
            );
            if members.is_empty() {
                y += Self::EMPTY_COMPARTMENT;
                continue;
            }
            y += Self::COMPARTMENT_PAD;
            for m in members {
                svg.text(
                    &m.text,
                    r.x + PAD_X,
                    y + lh / 2.0,
                    "start",
                    FONT_SIZE,
                    false,
                    m.is_abstract,
                    m.is_static,
                    st.color.as_deref(),
                );
                y += lh;
            }
            y += Self::COMPARTMENT_PAD;
        }
    }
}
