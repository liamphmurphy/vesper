//! `flowchart` / `graph` parser, layout-input builder, and SVG renderer.

use std::collections::{HashMap, HashSet};

use super::scan::{Cursor, EmMermaidSource, first_word, keyword, split_top_level, statements};
use super::shapes::MermaidShape;
use super::svg::{
    FONT_SIZE, MermaidMarker, MermaidStyle, SvgBuilder, clip_polyline, label_lines, line_height,
    lines_width, unquote, wrap_lines,
};
use super::{
    EmGraphCluster, EmGraphDirection, EmGraphEdge, EmGraphInput, EmGraphLayout, EmGraphNode,
    EmMermaidDrawing, EmMermaidError, EmMermaidRect, EmMermaidSize, EmMermaidTheme, MAX_EDGES,
    MAX_NODES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Solid,
    Dotted,
    Thick,
    Invisible,
}

#[derive(Debug, Clone)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: MermaidShape,
    pub classes: Vec<String>,
    pub style: MermaidStyle,
}

#[derive(Debug, Clone)]
pub struct FlowEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub line: LineKind,
    pub start: Option<MermaidMarker>,
    pub end: Option<MermaidMarker>,
}

#[derive(Debug, Clone)]
pub struct FlowSubgraph {
    pub id: String,
    pub title: String,
    pub parent: Option<String>,
    pub style: MermaidStyle,
    pub classes: Vec<String>,
}

struct ParsedLink {
    line: LineKind,
    start: Option<MermaidMarker>,
    end: Option<MermaidMarker>,
    label: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MermaidFlowchart {
    pub direction: EmGraphDirection,
    pub nodes: HashMap<String, FlowNode>,
    pub order: Vec<String>,
    pub parent_of: HashMap<String, String>,
    pub subgraphs: Vec<FlowSubgraph>,
    pub edges: Vec<FlowEdge>,
    pub class_defs: HashMap<String, MermaidStyle>,
    pub link_styles: HashMap<usize, MermaidStyle>,
    pub default_link_style: MermaidStyle,
}

impl Default for MermaidFlowchart {
    fn default() -> Self {
        Self {
            direction: EmGraphDirection::Down,
            nodes: HashMap::new(),
            order: Vec::new(),
            parent_of: HashMap::new(),
            subgraphs: Vec::new(),
            edges: Vec::new(),
            class_defs: HashMap::new(),
            link_styles: HashMap::new(),
            default_link_style: MermaidStyle::default(),
        }
    }
}

impl MermaidFlowchart {
    const OPENERS: [(&'static str, &'static [&'static str], MermaidShape); 12] = [
        ("(((", &[")))"], MermaidShape::DoubleCircle),
        ("((", &["))"], MermaidShape::Circle),
        ("([", &["])"], MermaidShape::Stadium),
        ("[[", &["]]"], MermaidShape::Subroutine),
        ("[(", &[")]"], MermaidShape::Cylinder),
        ("[/", &["/]", "\\]"], MermaidShape::LeanRight),
        ("[\\", &["\\]", "/]"], MermaidShape::LeanLeft),
        ("{{", &["}}"], MermaidShape::Hexagon),
        ("{", &["}"], MermaidShape::Rhombus),
        ("(", &[")"], MermaidShape::Round),
        (">", &["]"], MermaidShape::Asymmetric),
        ("[", &["]"], MermaidShape::Rect),
    ];

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut f = Self::default();
        let replaced = doc.header_rest.replace(';', " ; ");
        let (dir_word, rest) = first_word(&replaced);
        let mut header_rest = doc.header_rest.clone();
        if let Some(d) = EmGraphDirection::from_mermaid(&dir_word) {
            f.direction = d;
            header_rest = rest;
        }
        let mut stack: Vec<String> = Vec::new();
        let mut skipping_block = false;

        for stmt in statements(&doc.lines, &header_rest, doc.header_line) {
            let t = stmt.text.as_str();
            if skipping_block {
                if t.contains('}') {
                    skipping_block = false;
                }
                continue;
            }
            if t == "end" {
                if stack.pop().is_none() {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "\"end\" without a subgraph".into(),
                    });
                }
                continue;
            }
            if let Some(header) = keyword(t, "subgraph") {
                let (id, title) = Self::subgraph_header(&header, f.subgraphs.len());
                if f.subgraphs.iter().any(|sg| sg.id == id) {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: format!("subgraph \"{id}\" is defined twice"),
                    });
                }
                f.subgraphs.push(FlowSubgraph {
                    id: id.clone(),
                    title,
                    parent: stack.last().cloned(),
                    style: MermaidStyle::default(),
                    classes: Vec::new(),
                });
                stack.push(id);
                continue;
            }
            if keyword(t, "direction").is_some() {
                continue;
            }
            if let Some(rest) = keyword(t, "classDef") {
                let (names, css) = first_word(&rest);
                let style = MermaidStyle::parse_css(&css);
                for n in names.split(',').filter(|s| !s.is_empty()) {
                    f.class_defs.insert(n.to_string(), style.clone());
                }
                continue;
            }
            if let Some(rest) = keyword(t, "class") {
                let (ids, cls) = first_word(&rest);
                for id in ids.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    f.add_class(&cls, id);
                }
                continue;
            }
            if let Some(rest) = keyword(t, "style") {
                let (id, css) = first_word(&rest);
                let parsed = MermaidStyle::parse_css(&css);
                if let Some(sg) = f.subgraphs.iter_mut().find(|sg| sg.id == id) {
                    sg.style = parsed.merged_over(&sg.style);
                } else {
                    f.touch(&id, None);
                    if let Some(node) = f.nodes.get_mut(&id) {
                        node.style = parsed.merged_over(&node.style);
                    }
                }
                continue;
            }
            if let Some(rest) = keyword(t, "linkStyle") {
                let (which, css) = first_word(&rest);
                let style = MermaidStyle::parse_css(&css);
                if which == "default" {
                    f.default_link_style = style;
                } else {
                    for i in which.split(',').filter_map(|s| s.parse::<usize>().ok()) {
                        f.link_styles.insert(i, style.clone());
                    }
                }
                continue;
            }
            if t.starts_with("click ") || t.starts_with("accTitle") || t.starts_with("accDescr") {
                if t.starts_with("accDescr") && t.contains('{') && !t.contains('}') {
                    skipping_block = true;
                }
                continue;
            }
            f.parse_chain(t, stmt.number, stack.last().map(String::as_str))?;
        }

        if let Some(top) = stack.last() {
            let line = doc
                .lines
                .last()
                .map(|l| l.number)
                .unwrap_or(doc.header_line);
            return Err(EmMermaidError::Syntax {
                line,
                message: format!("subgraph \"{top}\" isn't closed with end"),
            });
        }
        f.resolve_subgraph_references();
        if f.nodes.len() + f.subgraphs.len() > MAX_NODES || f.edges.len() > MAX_EDGES {
            return Err(EmMermaidError::TooLarge);
        }
        Ok(f)
    }

    fn subgraph_header(s: &str, index: usize) -> (String, String) {
        let t = s.trim();
        if t.is_empty() {
            return (format!("subGraph{index}"), String::new());
        }
        if t.starts_with('"') {
            let title = unquote(t);
            return (title.clone(), title);
        }
        if let Some(open) = t.find('[')
            && t.ends_with(']')
        {
            let id = t[..open].trim();
            let title = unquote(&t[open + 1..t.len() - 1]);
            let final_id = if id.is_empty() {
                title.clone()
            } else {
                id.to_string()
            };
            return (final_id, title);
        }
        (t.to_string(), t.to_string())
    }

    fn add_class(&mut self, cls: &str, id: &str) {
        if let Some(sg) = self.subgraphs.iter_mut().find(|sg| sg.id == id) {
            sg.classes.push(cls.to_string());
            return;
        }
        self.touch(id, None);
        if let Some(n) = self.nodes.get_mut(id) {
            n.classes.push(cls.to_string());
        }
    }

    fn touch(&mut self, id: &str, subgraph: Option<&str>) {
        if !self.nodes.contains_key(id) {
            self.nodes.insert(
                id.to_string(),
                FlowNode {
                    id: id.to_string(),
                    label: id.to_string(),
                    shape: MermaidShape::Rect,
                    classes: Vec::new(),
                    style: MermaidStyle::default(),
                },
            );
            self.order.push(id.to_string());
        }
        if let Some(sg) = subgraph
            && !self.parent_of.contains_key(id)
            && id != sg
        {
            self.parent_of.insert(id.to_string(), sg.to_string());
        }
    }

    fn resolve_subgraph_references(&mut self) {
        let ids: HashSet<String> = self.subgraphs.iter().map(|s| s.id.clone()).collect();
        for id in &ids {
            if self.nodes.remove(id).is_some() {
                self.order.retain(|x| x != id);
                self.parent_of.remove(id);
            }
        }
        let edges = std::mem::take(&mut self.edges);
        self.edges = edges
            .into_iter()
            .filter(|e| {
                !((ids.contains(&e.from) && self.is_inside(&e.to, &e.from))
                    || (ids.contains(&e.to) && self.is_inside(&e.from, &e.to)))
            })
            .collect();
    }

    fn is_inside(&self, id: &str, subgraph: &str) -> bool {
        let mut p = self.parent_of.get(id).map(String::as_str).or_else(|| {
            self.subgraphs
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.parent.as_deref())
        });
        let mut guard = 0;
        while let Some(q) = p {
            if guard >= 64 {
                break;
            }
            if q == subgraph {
                return true;
            }
            p = self
                .subgraphs
                .iter()
                .find(|s| s.id == q)
                .and_then(|s| s.parent.as_deref());
            guard += 1;
        }
        false
    }

    fn parse_chain(
        &mut self,
        s: &str,
        line: i64,
        subgraph: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let mut c = Cursor::new(s);
        let mut previous = self.parse_group(&mut c, line, subgraph)?;
        loop {
            c.skip_spaces();
            if c.at_end() {
                break;
            }
            let Some(link) = Self::parse_link(&mut c) else {
                let preview: String = c.rest().chars().take(24).collect();
                return Err(EmMermaidError::Syntax {
                    line,
                    message: format!("unexpected \"{preview}\""),
                });
            };
            let next = self.parse_group(&mut c, line, subgraph)?;
            for a in &previous {
                for b in &next {
                    self.edges.push(FlowEdge {
                        from: a.clone(),
                        to: b.clone(),
                        label: link.label.clone(),
                        line: link.line,
                        start: link.start,
                        end: link.end,
                    });
                }
            }
            previous = next;
        }
        Ok(())
    }

    fn parse_group(
        &mut self,
        c: &mut Cursor,
        line: i64,
        subgraph: Option<&str>,
    ) -> Result<Vec<String>, EmMermaidError> {
        let mut ids = Vec::new();
        loop {
            c.skip_spaces();
            let Some(id) = self.parse_node(c, line, subgraph)? else {
                let msg = if c.at_end() {
                    "expected a node".to_string()
                } else {
                    let preview: String = c.rest().chars().take(24).collect();
                    format!("expected a node at \"{preview}\"")
                };
                return Err(EmMermaidError::Syntax { line, message: msg });
            };
            ids.push(id);
            c.skip_spaces();
            if !c.eat("&") {
                break;
            }
        }
        Ok(ids)
    }

    fn is_id_char(ch: char) -> bool {
        ch.is_alphanumeric() || ch == '_'
    }

    fn parse_node(
        &mut self,
        c: &mut Cursor,
        line: i64,
        subgraph: Option<&str>,
    ) -> Result<Option<String>, EmMermaidError> {
        let mut id = String::new();
        while let Some(ch) = c.peek() {
            if Self::is_id_char(ch) {
                id.push(ch);
                c.i += 1;
            } else if (ch == '-' || ch == '.') && c.peek_offset(1).is_some_and(Self::is_id_char) {
                let mut probe = c.clone();
                if Self::parse_link(&mut probe).is_some() {
                    break;
                }
                id.push(ch);
                c.i += 1;
            } else {
                break;
            }
        }
        if id.is_empty() {
            return Ok(None);
        }
        self.touch(&id, subgraph);
        if c.starts_with("@{") {
            c.i += 2;
            let mut body = String::new();
            while let Some(ch) = c.peek() {
                if ch == '}' {
                    break;
                }
                body.push(ch);
                c.i += 1;
            }
            if !c.eat("}") {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "\"@{\" isn't closed".into(),
                });
            }
            self.apply_shape_data(&body, &id);
        } else if let Some(&(open, closers, shape)) = Self::OPENERS
            .iter()
            .find(|&&(open, _, _)| c.starts_with(open))
        {
            c.i += open.chars().count();
            let opener_char = open.chars().last().unwrap_or('[');
            let (label, closer) = Self::read_label(c, closers, opener_char, line)?;
            let mut final_shape = shape;
            if shape == MermaidShape::LeanRight && closer == "\\]" {
                final_shape = MermaidShape::Trapezoid;
            }
            if shape == MermaidShape::LeanLeft && closer == "/]" {
                final_shape = MermaidShape::TrapezoidAlt;
            }
            if let Some(n) = self.nodes.get_mut(&id) {
                n.label = label;
                n.shape = final_shape;
            }
        }
        if c.eat(":::") {
            let mut cls = String::new();
            while let Some(ch) = c.peek() {
                if Self::is_id_char(ch) || ch == '-' {
                    cls.push(ch);
                    c.i += 1;
                } else {
                    break;
                }
            }
            if !cls.is_empty()
                && let Some(n) = self.nodes.get_mut(&id)
            {
                n.classes.push(cls);
            }
        }
        Ok(Some(id))
    }

    fn apply_shape_data(&mut self, body: &str, id: &str) {
        for part in split_top_level(body, &[',']) {
            let Some((k, v)) = part.split_once(':') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "label" => {
                    if let Some(n) = self.nodes.get_mut(id) {
                        n.label = unquote(val);
                    }
                }
                "shape" => {
                    let s = match unquote(val).to_ascii_lowercase().as_str() {
                        "rect" | "proc" | "process" | "rectangle" => Some(MermaidShape::Rect),
                        "rounded" | "event" => Some(MermaidShape::Round),
                        "stadium" | "pill" | "terminal" => Some(MermaidShape::Stadium),
                        "subroutine" | "subproc" | "fr-rect" => Some(MermaidShape::Subroutine),
                        "cyl" | "cylinder" | "database" | "db" => Some(MermaidShape::Cylinder),
                        "circle" | "circ" => Some(MermaidShape::Circle),
                        "dbl-circ" | "double-circle" => Some(MermaidShape::DoubleCircle),
                        "diam" | "diamond" | "decision" | "question" => Some(MermaidShape::Rhombus),
                        "hex" | "hexagon" | "prepare" => Some(MermaidShape::Hexagon),
                        "lean-r" | "lean-right" | "in-out" => Some(MermaidShape::LeanRight),
                        "lean-l" | "lean-left" | "out-in" => Some(MermaidShape::LeanLeft),
                        "trap-b" | "trapezoid" | "priority" => Some(MermaidShape::Trapezoid),
                        "trap-t" | "inv-trapezoid" | "manual" => Some(MermaidShape::TrapezoidAlt),
                        "odd" => Some(MermaidShape::Asymmetric),
                        _ => None,
                    };
                    if let Some(shape) = s
                        && let Some(n) = self.nodes.get_mut(id)
                    {
                        n.shape = shape;
                    }
                }
                _ => {}
            }
        }
    }

    fn read_label(
        c: &mut Cursor,
        closers: &[&str],
        opener: char,
        line: i64,
    ) -> Result<(String, String), EmMermaidError> {
        let mut label = String::new();
        if c.peek() == Some('"') {
            c.i += 1;
            while let Some(ch) = c.peek() {
                if ch == '"' {
                    break;
                }
                label.push(ch);
                c.i += 1;
            }
            if !c.eat("\"") {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "a quoted label isn't closed".into(),
                });
            }
            c.skip_spaces();
            let Some(&closer) = closers.iter().find(|&&cl| c.starts_with(cl)) else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: format!("expected {} after the label", closers[0]),
                });
            };
            c.i += closer.chars().count();
            return Ok((label, closer.to_string()));
        }
        let close_char = closers[0].chars().next().unwrap_or(']');
        let mut depth = 0usize;
        while !c.at_end() {
            if depth == 0
                && let Some(&closer) = closers.iter().find(|&&cl| c.starts_with(cl))
            {
                c.i += closer.chars().count();
                return Ok((label, closer.to_string()));
            }
            let ch = c.chars[c.i];
            if ch == opener && opener != close_char {
                depth += 1;
            }
            if ch == close_char && depth > 0 {
                depth -= 1;
            }
            label.push(ch);
            c.i += 1;
        }
        Err(EmMermaidError::Syntax {
            line,
            message: format!("expected {} to close the node", closers[0]),
        })
    }

    fn head(ch: Option<char>) -> Option<MermaidMarker> {
        match ch {
            Some('>') => Some(MermaidMarker::Arrow),
            Some('x') => Some(MermaidMarker::Cross),
            Some('o') => Some(MermaidMarker::Circle),
            _ => None,
        }
    }

    fn parse_link(c: &mut Cursor) -> Option<ParsedLink> {
        let save = c.clone();
        c.skip_spaces();
        let mut start = None;
        if c.peek() == Some('<') && matches!(c.peek_offset(1), Some('-' | '=')) {
            start = Some(MermaidMarker::Arrow);
            c.i += 1;
        } else if matches!(c.peek(), Some('o' | 'x'))
            && matches!(c.peek_offset(1), Some('-' | '='))
            && matches!(c.peek_offset(2), Some('-' | '=' | '.'))
        {
            start = Self::head(c.peek());
            c.i += 1;
        }

        let link = if c.starts_with("~~~") {
            while c.peek() == Some('~') {
                c.i += 1;
            }
            Some(ParsedLink {
                line: LineKind::Invisible,
                start: None,
                end: None,
                label: None,
            })
        } else if let Some(ch @ ('-' | '=')) = c.peek() {
            Self::line_body(c, ch)
        } else {
            None
        };

        let Some(mut l) = link else {
            *c = save;
            return None;
        };
        if l.start.is_none() {
            l.start = start;
        }
        c.skip_spaces();
        if c.peek() == Some('|') {
            c.i += 1;
            let mut text = String::new();
            while let Some(ch) = c.peek() {
                if ch == '|' {
                    break;
                }
                text.push(ch);
                c.i += 1;
            }
            if !c.eat("|") {
                *c = save;
                return None;
            }
            l.label = Some(text);
        }
        Some(l)
    }

    fn ends_here(c: &Cursor, after: isize) -> bool {
        match c.peek_offset(after) {
            None => true,
            Some(n) => !(n.is_alphanumeric() || n == '_'),
        }
    }

    fn take_head(c: &mut Cursor) -> Option<MermaidMarker> {
        let h = Self::head(c.peek())?;
        if h == MermaidMarker::Arrow || Self::ends_here(c, 1) {
            c.i += 1;
            Some(h)
        } else {
            None
        }
    }

    fn find_close(c: &Cursor, marker: &str) -> Option<(String, usize)> {
        let m: Vec<char> = marker.chars().collect();
        let mut k = c.i;
        while k + m.len() <= c.chars.len() {
            if c.chars[k..k + m.len()] == m[..] {
                let text: String = c.chars[c.i..k].iter().collect();
                let trimmed = text.trim();
                return if trimmed.is_empty() {
                    None
                } else {
                    Some((trimmed.to_string(), k))
                };
            }
            k += 1;
        }
        None
    }

    fn line_body(c: &mut Cursor, ch: char) -> Option<ParsedLink> {
        let kind = if ch == '=' {
            LineKind::Thick
        } else {
            LineKind::Solid
        };
        if ch == '-' && c.peek_offset(1) == Some('.') {
            c.i += 1;
            while c.peek() == Some('.') {
                c.i += 1;
            }
            if c.peek() == Some(' ') {
                let (text, end_at) = Self::find_close(c, ".-")?;
                c.i = end_at;
                while c.peek() == Some('.') {
                    c.i += 1;
                }
                if !c.eat("-") {
                    return None;
                }
                let end = Self::take_head(c);
                return Some(ParsedLink {
                    line: LineKind::Dotted,
                    start: None,
                    end,
                    label: Some(text),
                });
            }
            if !c.eat("-") {
                return None;
            }
            let end = Self::take_head(c);
            return Some(ParsedLink {
                line: LineKind::Dotted,
                start: None,
                end,
                label: None,
            });
        }
        let mut count = 0usize;
        while c.peek() == Some(ch) {
            count += 1;
            c.i += 1;
        }
        if count < 2 {
            return None;
        }
        if let Some(h) = Self::head(c.peek())
            && (h == MermaidMarker::Arrow || Self::ends_here(c, 1))
        {
            c.i += 1;
            return Some(ParsedLink {
                line: kind,
                start: None,
                end: Some(h),
                label: None,
            });
        }
        if count >= 3 {
            return Some(ParsedLink {
                line: kind,
                start: None,
                end: None,
                label: None,
            });
        }
        if c.peek() != Some(' ') {
            return None;
        }
        let doubled = format!("{ch}{ch}");
        let (text, end_at) = Self::find_close(c, &doubled)?;
        c.i = end_at;
        while c.peek() == Some(ch) {
            c.i += 1;
        }
        let end = Self::take_head(c);
        Some(ParsedLink {
            line: kind,
            start: None,
            end,
            label: Some(text),
        })
    }

    fn node_style(&self, n: &FlowNode) -> MermaidStyle {
        let mut s = self.class_defs.get("default").cloned().unwrap_or_default();
        for cls in &n.classes {
            if let Some(d) = self.class_defs.get(cls) {
                s = d.merged_over(&s);
            }
        }
        n.style.merged_over(&s)
    }

    pub fn graph_input(&self) -> EmGraphInput {
        let mut input = EmGraphInput::new(self.direction);
        let lh = line_height(FONT_SIZE);
        let mut added_clusters: HashSet<String> = HashSet::new();

        fn add_cluster(
            id: &str,
            subgraphs: &[FlowSubgraph],
            added: &mut HashSet<String>,
            input: &mut EmGraphInput,
            lh: f64,
        ) {
            if added.contains(id) {
                return;
            }
            let Some(sg) = subgraphs.iter().find(|s| s.id == id) else {
                return;
            };
            added.insert(id.to_string());
            if let Some(p) = sg.parent.as_deref() {
                add_cluster(p, subgraphs, added, input, lh);
            }
            let lines = label_lines(&sg.title);
            let header = if sg.title.is_empty() {
                12.0
            } else {
                lh * lines.len() as f64 + 14.0
            };
            input.add_cluster(EmGraphCluster {
                id: id.to_string(),
                parent: sg.parent.clone(),
                header,
                min_width: lines_width(&lines, FONT_SIZE, false) + 32.0,
                seq: 0,
            });
        }

        for id in &self.order {
            let Some(n) = self.nodes.get(id) else {
                continue;
            };
            if let Some(p) = self.parent_of.get(id) {
                add_cluster(p, &self.subgraphs, &mut added_clusters, &mut input, lh);
            }
            let lines = wrap_lines(&label_lines(&n.label), 220.0, FONT_SIZE, false);
            let text_size = EmMermaidSize {
                width: lines_width(&lines, FONT_SIZE, false),
                height: lh * lines.len() as f64,
            };
            input.add_node(EmGraphNode {
                id: id.clone(),
                size: n.shape.size(text_size),
                parent: self.parent_of.get(id).cloned(),
                seq: 0,
            });
        }
        for sg in &self.subgraphs {
            add_cluster(&sg.id, &self.subgraphs, &mut added_clusters, &mut input, lh);
        }
        for (i, e) in self.edges.iter().enumerate() {
            let label = e
                .label
                .as_deref()
                .filter(|l| !l.is_empty() && e.line != LineKind::Invisible)
                .map(|l| {
                    let lines = wrap_lines(&label_lines(l), 200.0, FONT_SIZE, false);
                    EmMermaidSize {
                        width: lines_width(&lines, FONT_SIZE, false) + 8.0,
                        height: lh * lines.len() as f64 + 4.0,
                    }
                });
            input.edges.push(EmGraphEdge {
                id: format!("e{i}"),
                source: e.from.clone(),
                target: e.to.clone(),
                label,
            });
        }
        input
    }

    pub fn draw_with_layout(
        &self,
        layout: &EmGraphLayout,
        theme: &EmMermaidTheme,
        title: Option<&str>,
    ) -> EmMermaidDrawing {
        let lh = line_height(FONT_SIZE);
        let node_map = layout.node_map();
        let cluster_map = layout.cluster_map();
        let edge_map = layout.edge_map();
        let label_map = layout.label_map();

        let mut svg = SvgBuilder::new(theme.clone());
        let size = svg.begin_diagram(layout.size, title, 16.0);

        let depth_of = |sg: &FlowSubgraph| -> usize {
            let mut d = 0;
            let mut p = sg.parent.as_deref();
            while let Some(q) = p {
                if d >= 64 {
                    break;
                }
                d += 1;
                p = self
                    .subgraphs
                    .iter()
                    .find(|s| s.id == q)
                    .and_then(|s| s.parent.as_deref());
            }
            d
        };
        let mut sgs: Vec<&FlowSubgraph> = self.subgraphs.iter().collect();
        sgs.sort_by_key(|sg| depth_of(sg));
        for sg in sgs {
            let Some(&r) = cluster_map.get(sg.id.as_str()) else {
                continue;
            };
            let mut style = MermaidStyle::default();
            for cls in &sg.classes {
                if let Some(d) = self.class_defs.get(cls) {
                    style = d.merged_over(&style);
                }
            }
            style = sg.style.merged_over(&style);
            svg.rect(
                r,
                4.0,
                style.fill.as_deref().unwrap_or(&theme.cluster_fill),
                Some(style.stroke.as_deref().unwrap_or(&theme.cluster_stroke)),
                Some(style.stroke_width.unwrap_or(1.0)),
                style.dash.as_deref(),
                None,
            );
            let lines = label_lines(&sg.title);
            svg.lines(
                &lines,
                r.mid_x(),
                r.y + 7.0,
                "middle",
                FONT_SIZE,
                false,
                style.color.as_deref(),
            );
        }

        let mut frames: Vec<EmMermaidRect> = Vec::new();
        for id in &self.order {
            let (Some(n), Some(&r)) = (self.nodes.get(id), node_map.get(id.as_str())) else {
                continue;
            };
            let style = self.node_style(n);
            n.shape.draw(
                &mut svg,
                r,
                style.fill.as_deref().unwrap_or(&theme.node_fill),
                style.stroke.as_deref().unwrap_or(&theme.node_stroke),
                style.stroke_width.unwrap_or(1.5),
                style.dash.as_deref(),
            );
            let lines = wrap_lines(&label_lines(&n.label), 220.0, FONT_SIZE, false);
            let off = n.shape.text_offset(r);
            let h = lh * lines.len() as f64;
            for (k, l) in lines.iter().enumerate() {
                svg.text(
                    l,
                    r.mid_x() + off.x,
                    r.mid_y() + off.y - h / 2.0 + lh * (k as f64 + 0.5),
                    "middle",
                    FONT_SIZE,
                    style.bold,
                    false,
                    false,
                    style.color.as_deref(),
                );
            }
            frames.push(r);
        }

        for (i, e) in self.edges.iter().enumerate() {
            if e.line == LineKind::Invisible {
                continue;
            }
            let key = format!("e{i}");
            let Some(raw_pts) = edge_map.get(key.as_str()) else {
                continue;
            };
            if raw_pts.len() < 2 {
                continue;
            }
            let mut pts = raw_pts.to_vec();
            if let (Some(n), Some(&r)) = (self.nodes.get(&e.from), node_map.get(e.from.as_str()))
                && let Some(o) = n.shape.outline(r)
            {
                clip_polyline(&mut pts, false, &o);
            }
            if let (Some(n), Some(&r)) = (self.nodes.get(&e.to), node_map.get(e.to.as_str()))
                && let Some(o) = n.shape.outline(r)
            {
                clip_polyline(&mut pts, true, &o);
            }
            let style = self
                .link_styles
                .get(&i)
                .cloned()
                .unwrap_or_default()
                .merged_over(&self.default_link_style);
            let width =
                style
                    .stroke_width
                    .unwrap_or(if e.line == LineKind::Thick { 3.0 } else { 1.5 });
            let dash = style
                .dash
                .as_deref()
                .or_else(|| (e.line == LineKind::Dotted).then_some("4 3"));
            svg.edge(
                &pts,
                style.stroke.as_deref().unwrap_or(&theme.line),
                width,
                dash,
                e.start,
                e.end,
            );
        }

        for (i, e) in self.edges.iter().enumerate() {
            if e.line == LineKind::Invisible {
                continue;
            }
            let Some(label) = e.label.as_deref().filter(|l| !l.is_empty()) else {
                continue;
            };
            let key = format!("e{i}");
            let Some(&r) = label_map.get(key.as_str()) else {
                continue;
            };
            let lines = wrap_lines(&label_lines(label), 200.0, FONT_SIZE, false);
            let style = self
                .link_styles
                .get(&i)
                .cloned()
                .unwrap_or_default()
                .merged_over(&self.default_link_style);
            svg.edge_label(&lines, r, style.color.as_deref(), FONT_SIZE);
        }

        svg.end_diagram();
        EmMermaidDrawing {
            svg: svg.document(size, title),
            node_frames: frames,
            texts: svg.texts,
        }
    }
}
