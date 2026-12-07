//! `stateDiagram` / `stateDiagram-v2` parser, layout-input builder, and SVG renderer.

use std::collections::{HashMap, HashSet, VecDeque};

use super::scan::{EmMermaidLine, EmMermaidSource, first_word, keyword, split_top_level};
use super::shapes::{MermaidShape, PAD_X, PAD_Y};
use super::svg::{
    FONT_SIZE, MermaidMarker, MermaidStyle, SvgBuilder, clip_polyline, label_lines, line_height,
    lines_width, svg_num, unquote, wrap_lines,
};
use super::{
    EmGraphCluster, EmGraphDirection, EmGraphEdge, EmGraphInput, EmGraphLayout, EmGraphNode,
    EmMermaidDrawing, EmMermaidError, EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme,
    MAX_EDGES, MAX_NODES,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateKind {
    Normal,
    Start,
    End,
    Choice,
    Fork,
    Join,
    Composite,
    Note,
}

#[derive(Debug, Clone)]
pub struct StateNode {
    pub id: String,
    pub label: String,
    pub descriptions: Vec<String>,
    pub kind: StateKind,
    pub classes: Vec<String>,
    pub style: MermaidStyle,
}

#[derive(Debug, Clone)]
pub struct Transition {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateNoteSide {
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct StateNote {
    pub id: String,
    pub state: String,
    pub side: StateNoteSide,
}

struct Scope {
    composite: String,
    container: String,
    line: i64,
}

#[derive(Debug, Clone)]
pub struct MermaidState {
    pub direction: EmGraphDirection,
    pub states: HashMap<String, StateNode>,
    pub order: Vec<String>,
    pub parent_of: HashMap<String, String>,
    pub regions: HashMap<String, Vec<String>>,
    pub transitions: Vec<Transition>,
    pub notes: Vec<StateNote>,
    pub class_defs: HashMap<String, MermaidStyle>,
}

impl Default for MermaidState {
    fn default() -> Self {
        Self {
            direction: EmGraphDirection::Down,
            states: HashMap::new(),
            order: Vec::new(),
            parent_of: HashMap::new(),
            regions: HashMap::new(),
            transitions: Vec::new(),
            notes: Vec::new(),
            class_defs: HashMap::new(),
        }
    }
}

/// The `:` that starts a description, skipping `:::class` markers.
pub fn description_colon(t: &str) -> Option<usize> {
    let bytes = t.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b':' {
            if t[i..].starts_with(":::") {
                i += 3;
                continue;
            }
            return Some(i);
        }
        i += 1;
    }
    None
}

impl MermaidState {
    const PSEUDO_SIZE: f64 = 16.0;
    const BAR_LENGTH: f64 = 72.0;
    const BAR_THICKNESS: f64 = 8.0;
    const CHOICE_SIZE: f64 = 28.0;

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut s = Self::default();
        let mut stack: Vec<Scope> = Vec::new();
        let mut open_note: Option<(StateNote, i64, Vec<String>)> = None;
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
                if open_note.is_some() {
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
            if let Some((note, line, mut text)) = open_note.take() {
                if t.eq_ignore_ascii_case("end note") {
                    s.add_note(note, text.join("\n"));
                } else {
                    text.push(t.to_string());
                    open_note = Some((note, line, text));
                }
                continue;
            }
            if skipping_block {
                if t.contains('}') {
                    skipping_block = false;
                }
                continue;
            }
            let container = stack.last().map(|sc| sc.container.clone());
            if t == "}" {
                if stack.pop().is_none() {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "\"}\" without a composite state".into(),
                    });
                }
                continue;
            }
            if t.len() >= 2 && t.chars().all(|c| c == '-') {
                let Some(top) = stack.last_mut() else {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "\"--\" outside a composite state".into(),
                    });
                };
                let comp = top.composite.clone();
                top.container = s.add_region(&comp);
                continue;
            }
            if let Some(rest) = keyword(t, "direction") {
                if stack.is_empty()
                    && let Some(d) = EmGraphDirection::from_mermaid(&rest)
                {
                    s.direction = d;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "classDef") {
                let (names, css) = first_word(&rest);
                let style = MermaidStyle::parse_css(&css);
                for n in names.split(',').filter(|x| !x.is_empty()) {
                    s.class_defs.insert(n.to_string(), style.clone());
                }
                continue;
            }
            if let Some(rest) = keyword(t, "class") {
                let (ids, cls) = first_word(&rest);
                for id in ids.split(',').map(str::trim).filter(|x| !x.is_empty()) {
                    s.touch(id, container.as_deref(), StateKind::Normal);
                    if let Some(st) = s.states.get_mut(id) {
                        st.classes.push(cls.clone());
                    }
                }
                continue;
            }
            if let Some(rest) = keyword(t, "style") {
                let (id, css) = first_word(&rest);
                if id.is_empty() {
                    continue;
                }
                s.touch(&id, container.as_deref(), StateKind::Normal);
                let parsed = MermaidStyle::parse_css(&css);
                if let Some(st) = s.states.get_mut(&id) {
                    st.style = parsed.merged_over(&st.style);
                }
                continue;
            }
            if t.starts_with("accTitle")
                || t.starts_with("accDescr")
                || t.starts_with("click ")
                || keyword(t, "hide").is_some()
                || keyword(t, "scale").is_some()
            {
                if t.starts_with("accDescr") && t.contains('{') && !t.contains('}') {
                    skipping_block = true;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "note") {
                if let Some((note, text)) =
                    s.parse_note(&rest, stmt.number, container.as_deref())?
                {
                    if let Some(body) = text {
                        s.add_note(note, body);
                    } else {
                        open_note = Some((note, stmt.number, Vec::new()));
                    }
                }
                continue;
            }
            if let Some(rest) = keyword(t, "state") {
                if let Some(comp) =
                    s.parse_state_declaration(&rest, stmt.number, container.as_deref())?
                {
                    stack.push(Scope {
                        composite: comp.clone(),
                        container: comp,
                        line: stmt.number,
                    });
                }
                continue;
            }
            if let Some(arrow) = t.find("-->")
                && description_colon(t).is_none_or(|c| c > arrow)
            {
                s.parse_transition(t, arrow, stmt.number, container.as_deref())?;
                continue;
            }
            s.parse_state_line(t, stmt.number, container.as_deref())?;
        }

        if let Some((_, line, _)) = open_note {
            return Err(EmMermaidError::Syntax {
                line,
                message: "note isn't closed with end note".into(),
            });
        }
        if let Some(top) = stack.last() {
            return Err(EmMermaidError::Syntax {
                line: top.line,
                message: format!("composite state \"{}\" isn't closed with }}", top.composite),
            });
        }
        if s.states.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "the diagram has no states".into(),
            });
        }
        let clusters: usize = s.regions.values().map(Vec::len).sum();
        if s.states.len() + clusters + s.notes.len() > MAX_NODES || s.transitions.len() > MAX_EDGES
        {
            return Err(EmMermaidError::TooLarge);
        }
        s.drop_transitions_into_own_composite();
        Ok(s)
    }

    fn is_valid_id(s: &str) -> bool {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    }

    fn reference(s: &str, line: i64) -> Result<(String, Option<String>), EmMermaidError> {
        let t = s.trim();
        let (id_part, cls_part) = match t.split_once(":::") {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (t, None),
        };
        if id_part != "[*]" && !Self::is_valid_id(id_part) {
            return Err(EmMermaidError::Syntax {
                line,
                message: if id_part.is_empty() {
                    "expected a state".into()
                } else {
                    format!("\"{id_part}\" isn't a state name")
                },
            });
        }
        Ok((
            id_part.to_string(),
            cls_part.filter(|c| !c.is_empty()).map(ToOwned::to_owned),
        ))
    }

    fn touch(&mut self, id: &str, container: Option<&str>, kind: StateKind) {
        if !self.states.contains_key(id) {
            self.states.insert(
                id.to_string(),
                StateNode {
                    id: id.to_string(),
                    label: id.to_string(),
                    descriptions: Vec::new(),
                    kind,
                    classes: Vec::new(),
                    style: MermaidStyle::default(),
                },
            );
            self.order.push(id.to_string());
        }
        if let Some(c) = container
            && !self.parent_of.contains_key(id)
            && id != c
        {
            self.parent_of.insert(id.to_string(), c.to_string());
        }
    }

    fn pseudo_state(&mut self, start: bool, container: Option<&str>) -> String {
        let id = format!(
            "\u{1F}{}\u{1F}{}",
            if start { "start" } else { "end" },
            container.unwrap_or("")
        );
        self.touch(
            &id,
            container,
            if start {
                StateKind::Start
            } else {
                StateKind::End
            },
        );
        id
    }

    fn add_region(&mut self, composite: &str) -> String {
        let mut list = self.regions.get(composite).cloned().unwrap_or_default();
        if list.is_empty() {
            let first = format!("\u{1F}region\u{1F}{composite}\u{1F}0");
            for parent in self.parent_of.values_mut() {
                if parent == composite {
                    *parent = first.clone();
                }
            }
            for start in [true, false] {
                let kind_str = if start { "start" } else { "end" };
                let old = format!("\u{1F}{kind_str}\u{1F}{composite}");
                if let Some(st) = self.states.remove(&old) {
                    let new_id = format!("\u{1F}{kind_str}\u{1F}{first}");
                    self.states.insert(
                        new_id.clone(),
                        StateNode {
                            id: new_id.clone(),
                            label: st.label,
                            descriptions: Vec::new(),
                            kind: st.kind,
                            classes: Vec::new(),
                            style: MermaidStyle::default(),
                        },
                    );
                    for o in &mut self.order {
                        if o == &old {
                            *o = new_id.clone();
                        }
                    }
                    self.parent_of.remove(&old);
                    self.parent_of.insert(new_id.clone(), first.clone());
                    for tr in &mut self.transitions {
                        if tr.from == old {
                            tr.from = new_id.clone();
                        }
                        if tr.to == old {
                            tr.to = new_id.clone();
                        }
                    }
                }
            }
            list.push(first.clone());
            self.parent_of.insert(first, composite.to_string());
        }
        let next = format!("\u{1F}region\u{1F}{composite}\u{1F}{}", list.len());
        list.push(next.clone());
        self.parent_of.insert(next.clone(), composite.to_string());
        self.regions.insert(composite.to_string(), list);
        next
    }

    fn parse_state_declaration(
        &mut self,
        rest: &str,
        line: i64,
        container: Option<&str>,
    ) -> Result<Option<String>, EmMermaidError> {
        let mut t = rest.trim().to_string();
        let mut opens = false;
        if let Some(stripped) = t.strip_suffix('{') {
            opens = true;
            t = stripped.trim().to_string();
        }
        let mut label: Option<String> = None;
        let (raw_id, after) = if let Some(after_open) = t.strip_prefix('"') {
            let Some(close) = after_open.find('"') else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "a quoted state name isn't closed".into(),
                });
            };
            label = Some(after_open[..close].to_string());
            let tail = after_open[close + 1..].trim();
            let Some(as_rest) = keyword(tail, "as") else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "expected state \"name\" as id".into(),
                });
            };
            first_word(&as_rest)
        } else {
            let (mut id, mut after) = first_word(&t);
            if let Some(colon) = description_colon(&id) {
                after = format!("{} {after}", &id[colon..]);
                id = id[..colon].to_string();
            }
            if let Some(as_rest) = keyword(&after, "as") {
                label = Some(unquote(&as_rest));
                after.clear();
            }
            (id, after)
        };
        let (id, cls) = Self::reference(&raw_id, line)?;
        if id == "[*]" {
            return Err(EmMermaidError::Syntax {
                line,
                message: "[*] can't be declared as a state".into(),
            });
        }
        self.touch(&id, container, StateKind::Normal);
        if let Some(l) = label
            && let Some(st) = self.states.get_mut(&id)
        {
            st.label = l;
        }
        if let Some(c) = cls
            && let Some(st) = self.states.get_mut(&id)
        {
            st.classes.push(c);
        }
        let after_trim = after.trim();
        if after_trim.starts_with("<<") && after_trim.ends_with(">>") {
            let inner = after_trim[2..after_trim.len() - 2].to_ascii_lowercase();
            if let Some(st) = self.states.get_mut(&id) {
                match inner.as_str() {
                    "choice" => st.kind = StateKind::Choice,
                    "fork" => st.kind = StateKind::Fork,
                    "join" => st.kind = StateKind::Join,
                    _ => {}
                }
            }
        } else if let Some(text) = after_trim.strip_prefix(':') {
            let text = text.trim();
            if !text.is_empty()
                && let Some(st) = self.states.get_mut(&id)
            {
                st.descriptions.push(text.to_string());
            }
        } else if !after_trim.is_empty() {
            let preview: String = after_trim.chars().take(24).collect();
            return Err(EmMermaidError::Syntax {
                line,
                message: format!("unexpected \"{preview}\" after the state"),
            });
        }
        if opens {
            if let Some(st) = self.states.get_mut(&id) {
                st.kind = StateKind::Composite;
            }
            Ok(Some(id))
        } else {
            Ok(None)
        }
    }

    fn parse_state_line(
        &mut self,
        t: &str,
        line: i64,
        container: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let (head, text) = match description_colon(t) {
            Some(colon) => (&t[..colon], Some(t[colon + 1..].trim())),
            None => (t, None),
        };
        if head.trim().contains(' ') {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected a state or a transition like A --> B".into(),
            });
        }
        let (id, cls) = Self::reference(head, line)?;
        if id == "[*]" {
            return Err(EmMermaidError::Syntax {
                line,
                message: "[*] needs a transition".into(),
            });
        }
        self.touch(&id, container, StateKind::Normal);
        if let Some(c) = cls
            && let Some(st) = self.states.get_mut(&id)
        {
            st.classes.push(c);
        }
        if let Some(desc) = text.filter(|s| !s.is_empty())
            && let Some(st) = self.states.get_mut(&id)
        {
            st.descriptions.push(desc.to_string());
        }
        Ok(())
    }

    fn parse_transition(
        &mut self,
        t: &str,
        arrow: usize,
        line: i64,
        container: Option<&str>,
    ) -> Result<(), EmMermaidError> {
        let lhs = &t[..arrow];
        let mut rhs = &t[arrow + 3..];
        let mut label: Option<String> = None;
        if let Some(colon) = description_colon(rhs) {
            let l = rhs[colon + 1..].trim();
            if !l.is_empty() {
                label = Some(l.to_string());
            }
            rhs = &rhs[..colon];
        }
        if lhs.trim().is_empty() || rhs.trim().is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a transition needs a state on both ends".into(),
            });
        }
        let (a, a_cls) = Self::reference(lhs, line)?;
        let (b, b_cls) = Self::reference(rhs, line)?;
        let from = if a == "[*]" {
            self.pseudo_state(true, container)
        } else {
            self.touch(&a, container, StateKind::Normal);
            a
        };
        let to = if b == "[*]" {
            self.pseudo_state(false, container)
        } else {
            self.touch(&b, container, StateKind::Normal);
            b
        };
        if let Some(c) = a_cls
            && let Some(st) = self.states.get_mut(&from)
        {
            st.classes.push(c);
        }
        if let Some(c) = b_cls
            && let Some(st) = self.states.get_mut(&to)
        {
            st.classes.push(c);
        }
        self.transitions.push(Transition { from, to, label });
        Ok(())
    }

    fn parse_note(
        &mut self,
        rest: &str,
        line: i64,
        container: Option<&str>,
    ) -> Result<Option<(StateNote, Option<String>)>, EmMermaidError> {
        if let Some(after_open) = rest.strip_prefix('"') {
            let Some(close) = after_open.find('"') else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "a quoted note isn't closed".into(),
                });
            };
            let text = after_open[..close].to_string();
            let tail = after_open[close + 1..].trim();
            let Some(id) = keyword(tail, "as").filter(|id| Self::is_valid_id(id)) else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "expected note \"text\" as id".into(),
                });
            };
            self.touch(&id, container, StateKind::Note);
            if let Some(st) = self.states.get_mut(&id) {
                st.label = text;
            }
            return Ok(None);
        }
        let (side, mut body) = if let Some(r) = keyword(rest, "left of") {
            (StateNoteSide::Left, r)
        } else if let Some(r) = keyword(rest, "right of") {
            (StateNoteSide::Right, r)
        } else {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a note goes left of or right of a state".into(),
            });
        };
        let mut text = None;
        if let Some(colon) = description_colon(&body) {
            text = Some(body[colon + 1..].trim().to_string());
            body = body[..colon].to_string();
        }
        let (target, _) = Self::reference(&body, line)?;
        if target == "[*]" {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a note needs a state".into(),
            });
        }
        self.touch(&target, container, StateKind::Normal);
        let note = StateNote {
            id: format!("\u{1F}note\u{1F}{}", self.notes.len()),
            state: target,
            side,
        };
        Ok(Some((note, text)))
    }

    fn add_note(&mut self, note: StateNote, text: String) {
        let id = note.id.clone();
        self.notes.push(note);
        self.states.insert(
            id.clone(),
            StateNode {
                id,
                label: text,
                descriptions: Vec::new(),
                kind: StateKind::Note,
                classes: Vec::new(),
                style: MermaidStyle::default(),
            },
        );
    }

    fn drop_transitions_into_own_composite(&mut self) {
        let transitions = std::mem::take(&mut self.transitions);
        self.transitions = transitions
            .into_iter()
            .filter(|t| {
                let from_comp =
                    self.states.get(&t.from).map(|s| s.kind) == Some(StateKind::Composite);
                let to_comp = self.states.get(&t.to).map(|s| s.kind) == Some(StateKind::Composite);
                !((from_comp && self.is_inside(&t.to, &t.from))
                    || (to_comp && self.is_inside(&t.from, &t.to)))
            })
            .collect();
    }

    fn is_inside(&self, id: &str, composite: &str) -> bool {
        let mut p = self.parent_of.get(id).map(String::as_str);
        let mut guard = 0;
        while let Some(q) = p {
            if guard >= 64 {
                break;
            }
            if q == composite {
                return true;
            }
            p = self.parent_of.get(q).map(String::as_str);
            guard += 1;
        }
        false
    }

    fn style(&self, s: &StateNode) -> MermaidStyle {
        let mut out = self.class_defs.get("default").cloned().unwrap_or_default();
        for cls in &s.classes {
            if let Some(d) = self.class_defs.get(cls) {
                out = d.merged_over(&out);
            }
        }
        s.style.merged_over(&out)
    }

    fn text_lines(s: &StateNode) -> (Vec<String>, Vec<String>) {
        let title = wrap_lines(&label_lines(&s.label), 280.0, FONT_SIZE, false);
        let desc_raw: Vec<String> = s.descriptions.iter().flat_map(|d| label_lines(d)).collect();
        let desc = wrap_lines(&desc_raw, 280.0, FONT_SIZE, false);
        (title, desc)
    }

    fn node_size(&self, s: &StateNode) -> EmMermaidSize {
        let lh = line_height(FONT_SIZE);
        let horizontal = matches!(
            self.direction,
            EmGraphDirection::Right | EmGraphDirection::Left
        );
        match s.kind {
            StateKind::Start | StateKind::End => EmMermaidSize {
                width: Self::PSEUDO_SIZE,
                height: Self::PSEUDO_SIZE,
            },
            StateKind::Choice => EmMermaidSize {
                width: Self::CHOICE_SIZE,
                height: Self::CHOICE_SIZE,
            },
            StateKind::Fork | StateKind::Join => {
                if horizontal {
                    EmMermaidSize {
                        width: Self::BAR_THICKNESS,
                        height: Self::BAR_LENGTH,
                    }
                } else {
                    EmMermaidSize {
                        width: Self::BAR_LENGTH,
                        height: Self::BAR_THICKNESS,
                    }
                }
            }
            StateKind::Note => {
                let lines = wrap_lines(&label_lines(&s.label), 200.0, FONT_SIZE, false);
                EmMermaidSize {
                    width: lines_width(&lines, FONT_SIZE, false) + 20.0,
                    height: lh * lines.len() as f64 + 14.0,
                }
            }
            StateKind::Normal | StateKind::Composite => {
                let (title, desc) = Self::text_lines(s);
                let w = lines_width(&title, FONT_SIZE, false)
                    .max(lines_width(&desc, FONT_SIZE, false))
                    + PAD_X * 2.0;
                let mut h = lh * title.len() as f64 + PAD_Y * 2.0;
                if !desc.is_empty() {
                    h += lh * desc.len() as f64 + 10.0;
                }
                EmMermaidSize {
                    width: w.max(56.0),
                    height: h,
                }
            }
        }
    }

    fn header_height(s: &StateNode) -> f64 {
        let (title, desc) = Self::text_lines(s);
        line_height(FONT_SIZE) * (title.len() + desc.len()) as f64 + 22.0
    }

    pub fn graph_input(&self) -> EmGraphInput {
        let mut input = EmGraphInput::new(self.direction);
        let lh = line_height(FONT_SIZE);

        let mut note_group: HashMap<String, String> = HashMap::new();
        for n in &self.notes {
            note_group
                .entry(n.state.clone())
                .or_insert_with(|| format!("\u{1F}notes\u{1F}{}", n.state));
        }

        let mut added: HashSet<String> = HashSet::new();

        #[allow(clippy::too_many_arguments)]
        fn add_notes(
            state: &MermaidState,
            id: &str,
            side: StateNoteSide,
            note_group: &HashMap<String, String>,
            input: &mut EmGraphInput,
        ) {
            for n in &state.notes {
                if n.state == id
                    && n.side == side
                    && let Some(s) = state.states.get(&n.id)
                {
                    input.add_node(EmGraphNode {
                        id: n.id.clone(),
                        size: state.node_size(s),
                        parent: note_group.get(id).cloned(),
                        seq: 0,
                    });
                }
            }
        }

        fn add_cluster(
            state: &MermaidState,
            id: &str,
            note_group: &HashMap<String, String>,
            added: &mut HashSet<String>,
            input: &mut EmGraphInput,
        ) {
            if added.contains(id) {
                return;
            }
            added.insert(id.to_string());
            if let Some((owner, _)) = note_group.iter().find(|(_, v)| v.as_str() == id) {
                if let Some(p) = state.parent_of.get(owner) {
                    add_cluster(state, p, note_group, added, input);
                }
                input.add_cluster(EmGraphCluster {
                    id: id.to_string(),
                    parent: state.parent_of.get(owner).cloned(),
                    header: 0.0,
                    min_width: 0.0,
                    seq: 0,
                });
                return;
            }
            let layout_parent = note_group
                .get(id)
                .or_else(|| state.parent_of.get(id))
                .cloned();
            if let Some(p) = layout_parent.as_deref() {
                add_cluster(state, p, note_group, added, input);
            }
            if let Some(s) = state.states.get(id) {
                add_notes(state, id, StateNoteSide::Left, note_group, input);
                let (title_lines, desc) = MermaidState::text_lines(s);
                input.add_cluster(EmGraphCluster {
                    id: id.to_string(),
                    parent: layout_parent,
                    header: MermaidState::header_height(s),
                    min_width: lines_width(&title_lines, FONT_SIZE, false)
                        .max(lines_width(&desc, FONT_SIZE, false))
                        + 32.0,
                    seq: 0,
                });
                add_notes(state, id, StateNoteSide::Right, note_group, input);
            } else {
                input.add_cluster(EmGraphCluster {
                    id: id.to_string(),
                    parent: layout_parent,
                    header: 8.0,
                    min_width: 40.0,
                    seq: 0,
                });
            }
        }

        for id in &self.order {
            let Some(s) = self.states.get(id) else {
                continue;
            };
            if s.kind == StateKind::Composite {
                add_cluster(self, id, &note_group, &mut added, &mut input);
                continue;
            }
            let lp = note_group
                .get(id)
                .or_else(|| self.parent_of.get(id))
                .cloned();
            if let Some(p) = lp.as_deref() {
                add_cluster(self, p, &note_group, &mut added, &mut input);
            }
            add_notes(self, id, StateNoteSide::Left, &note_group, &mut input);
            input.add_node(EmGraphNode {
                id: id.clone(),
                size: self.node_size(s),
                parent: lp,
                seq: 0,
            });
            add_notes(self, id, StateNoteSide::Right, &note_group, &mut input);
        }

        let mut region_keys: Vec<&String> = self.regions.keys().collect();
        region_keys.sort();
        for k in region_keys {
            for r in &self.regions[k] {
                add_cluster(self, r, &note_group, &mut added, &mut input);
            }
        }

        for (i, t) in self.transitions.iter().enumerate() {
            let label = t.label.as_deref().map(|l| {
                let lines = wrap_lines(&label_lines(l), 200.0, FONT_SIZE, false);
                EmMermaidSize {
                    width: lines_width(&lines, FONT_SIZE, false) + 8.0,
                    height: lh * lines.len() as f64 + 4.0,
                }
            });
            input.edges.push(EmGraphEdge {
                id: format!("e{i}"),
                source: t.from.clone(),
                target: t.to.clone(),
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

        let depth_of = |id: &str| -> usize {
            let mut d = 0;
            let mut p = self.parent_of.get(id).map(String::as_str);
            while let Some(q) = p {
                if d >= 64 {
                    break;
                }
                d += 1;
                p = self.parent_of.get(q).map(String::as_str);
            }
            d
        };

        let mut composites: Vec<&String> = self
            .order
            .iter()
            .filter(|id| self.states.get(*id).map(|s| s.kind) == Some(StateKind::Composite))
            .collect();
        composites.sort_by(|a, b| (depth_of(a), a.as_str()).cmp(&(depth_of(b), b.as_str())));

        for id in composites {
            let (Some(s), Some(&r)) = (self.states.get(id), cluster_map.get(id.as_str())) else {
                continue;
            };
            let st = self.style(s);
            let stroke = st.stroke.as_deref().unwrap_or(&theme.node_stroke);
            svg.rect(
                r,
                6.0,
                st.fill.as_deref().unwrap_or(&theme.cluster_fill),
                Some(stroke),
                Some(st.stroke_width.unwrap_or(1.0)),
                st.dash.as_deref(),
                None,
            );
            let (title_lines, desc) = Self::text_lines(s);
            let mut combined = title_lines;
            combined.extend(desc);
            svg.lines(
                &combined,
                r.mid_x(),
                r.y + 6.0,
                "middle",
                FONT_SIZE,
                false,
                st.color.as_deref(),
            );
            let divider = r.y + lh * combined.len() as f64 + 12.0;
            svg.line(
                EmMermaidPoint { x: r.x, y: divider },
                EmMermaidPoint {
                    x: r.max_x(),
                    y: divider,
                },
                stroke,
                1.0,
                None,
            );
            if let Some(regs) = self.regions.get(id) {
                let boxes: Vec<EmMermaidRect> = regs
                    .iter()
                    .filter_map(|rid| cluster_map.get(rid.as_str()).copied())
                    .collect();
                for pair in boxes.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if b.x >= a.max_x() - 1.0 {
                        let x = (a.max_x() + b.x) / 2.0;
                        svg.line(
                            EmMermaidPoint { x, y: divider },
                            EmMermaidPoint { x, y: r.max_y() },
                            &theme.cluster_stroke,
                            1.0,
                            Some("5 4"),
                        );
                    } else {
                        let y = (a.max_y() + b.y) / 2.0;
                        svg.line(
                            EmMermaidPoint { x: r.x, y },
                            EmMermaidPoint { x: r.max_x(), y },
                            &theme.cluster_stroke,
                            1.0,
                            Some("5 4"),
                        );
                    }
                }
            }
        }

        let mut frames = Vec::new();
        for id in &self.order {
            let Some(s) = self.states.get(id) else {
                continue;
            };
            if s.kind == StateKind::Composite {
                continue;
            }
            let Some(&r) = node_map.get(id.as_str()) else {
                continue;
            };
            self.draw_state(&mut svg, s, r, theme);
            frames.push(r);
        }
        for n in &self.notes {
            let (Some(s), Some(&r)) = (self.states.get(&n.id), node_map.get(n.id.as_str())) else {
                continue;
            };
            self.draw_state(&mut svg, s, r, theme);
            frames.push(r);
            let Some(&target) = node_map
                .get(n.state.as_str())
                .or_else(|| cluster_map.get(n.state.as_str()))
            else {
                continue;
            };
            let (a, b) = if r.max_x() <= target.x {
                (
                    EmMermaidPoint {
                        x: r.max_x(),
                        y: r.mid_y(),
                    },
                    EmMermaidPoint {
                        x: target.x,
                        y: r.mid_y(),
                    },
                )
            } else if r.x >= target.max_x() {
                (
                    EmMermaidPoint {
                        x: r.x,
                        y: r.mid_y(),
                    },
                    EmMermaidPoint {
                        x: target.max_x(),
                        y: r.mid_y(),
                    },
                )
            } else if r.max_y() <= target.y {
                (
                    EmMermaidPoint {
                        x: r.mid_x(),
                        y: r.max_y(),
                    },
                    EmMermaidPoint {
                        x: r.mid_x(),
                        y: target.y,
                    },
                )
            } else {
                (
                    EmMermaidPoint {
                        x: r.mid_x(),
                        y: r.y,
                    },
                    EmMermaidPoint {
                        x: r.mid_x(),
                        y: target.max_y(),
                    },
                )
            };
            svg.line(a, b, &theme.note_stroke, 1.0, Some("3 3"));
        }

        for (i, t) in self.transitions.iter().enumerate() {
            let key = format!("e{i}");
            let Some(raw_pts) = edge_map.get(key.as_str()) else {
                continue;
            };
            if raw_pts.len() < 2 {
                continue;
            }
            let mut pts = raw_pts.to_vec();
            if let (Some(s), Some(&r)) = (self.states.get(&t.from), node_map.get(t.from.as_str()))
                && let Some(o) = Self::outline(s, r)
            {
                clip_polyline(&mut pts, false, &o);
            }
            if let (Some(s), Some(&r)) = (self.states.get(&t.to), node_map.get(t.to.as_str()))
                && let Some(o) = Self::outline(s, r)
            {
                clip_polyline(&mut pts, true, &o);
            }
            svg.edge(
                &pts,
                &theme.line,
                1.5,
                None,
                None,
                Some(MermaidMarker::Arrow),
            );
        }

        for (i, t) in self.transitions.iter().enumerate() {
            let Some(label) = t.label.as_deref() else {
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

    fn outline(s: &StateNode, r: EmMermaidRect) -> Option<Vec<EmMermaidPoint>> {
        match s.kind {
            StateKind::Start | StateKind::End => MermaidShape::Circle.outline(r),
            StateKind::Choice => MermaidShape::Rhombus.outline(r),
            _ => None,
        }
    }

    fn draw_state(
        &self,
        svg: &mut SvgBuilder,
        s: &StateNode,
        r: EmMermaidRect,
        theme: &EmMermaidTheme,
    ) {
        let st = self.style(s);
        let lh = line_height(FONT_SIZE);
        match s.kind {
            StateKind::Start => {
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(r.mid_x()))),
                        ("cy", Some(svg_num(r.mid_y()))),
                        ("r", Some(svg_num(r.width / 2.0))),
                        (
                            "fill",
                            Some(st.fill.as_deref().unwrap_or(&theme.text).to_string()),
                        ),
                    ],
                );
            }
            StateKind::End => {
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(r.mid_x()))),
                        ("cy", Some(svg_num(r.mid_y()))),
                        ("r", Some(svg_num(r.width / 2.0))),
                        ("fill", Some(theme.background.clone())),
                        (
                            "stroke",
                            Some(st.stroke.as_deref().unwrap_or(&theme.text).to_string()),
                        ),
                        ("stroke-width", Some("1.5".to_string())),
                    ],
                );
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(r.mid_x()))),
                        ("cy", Some(svg_num(r.mid_y()))),
                        ("r", Some(svg_num(r.width / 2.0 - 4.0))),
                        (
                            "fill",
                            Some(st.fill.as_deref().unwrap_or(&theme.text).to_string()),
                        ),
                    ],
                );
            }
            StateKind::Choice => {
                MermaidShape::Rhombus.draw(
                    svg,
                    r,
                    st.fill.as_deref().unwrap_or(&theme.node_fill),
                    st.stroke.as_deref().unwrap_or(&theme.node_stroke),
                    st.stroke_width.unwrap_or(1.5),
                    st.dash.as_deref(),
                );
            }
            StateKind::Fork | StateKind::Join => {
                svg.rect(
                    r,
                    2.0,
                    st.fill.as_deref().unwrap_or(&theme.text),
                    None,
                    None,
                    None,
                    None,
                );
            }
            StateKind::Note => {
                svg.rect(
                    r,
                    2.0,
                    &theme.note_fill,
                    Some(&theme.note_stroke),
                    Some(1.0),
                    None,
                    None,
                );
                let lines = wrap_lines(&label_lines(&s.label), 200.0, FONT_SIZE, false);
                svg.lines(
                    &lines,
                    r.mid_x(),
                    r.mid_y() - lh * lines.len() as f64 / 2.0,
                    "middle",
                    FONT_SIZE,
                    false,
                    None,
                );
            }
            StateKind::Normal | StateKind::Composite => {
                let stroke = st.stroke.as_deref().unwrap_or(&theme.node_stroke);
                svg.rect(
                    r,
                    6.0,
                    st.fill.as_deref().unwrap_or(&theme.node_fill),
                    Some(stroke),
                    Some(st.stroke_width.unwrap_or(1.5)),
                    st.dash.as_deref(),
                    None,
                );
                let (title, desc) = Self::text_lines(s);
                if desc.is_empty() {
                    svg.lines(
                        &title,
                        r.mid_x(),
                        r.mid_y() - lh * title.len() as f64 / 2.0,
                        "middle",
                        FONT_SIZE,
                        st.bold,
                        st.color.as_deref(),
                    );
                } else {
                    let top = r.y + PAD_Y;
                    svg.lines(
                        &title,
                        r.mid_x(),
                        top,
                        "middle",
                        FONT_SIZE,
                        st.bold,
                        st.color.as_deref(),
                    );
                    let divider = top + lh * title.len() as f64 + 5.0;
                    svg.line(
                        EmMermaidPoint { x: r.x, y: divider },
                        EmMermaidPoint {
                            x: r.max_x(),
                            y: divider,
                        },
                        stroke,
                        1.0,
                        None,
                    );
                    svg.lines(
                        &desc,
                        r.mid_x(),
                        divider + 5.0,
                        "middle",
                        FONT_SIZE,
                        false,
                        st.color.as_deref(),
                    );
                }
            }
        }
    }
}
