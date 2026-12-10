//! Mermaid flowchart parser and pure-Rust layered Sugiyama layout importer.
//!
//! Exact Rust port of `design-worker/lib/designs/mermaid.ts`, replacing ELK with
//! a deterministic pure-Rust layered layout + orthogonal connector routing via
//! `crate::router::connector_path`.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::layout::fallback_color;
use crate::metrics::measure;
use crate::router::{Box2D, Pt2D, STUB_LEN, connector_path};
use crate::schema::{
    DesignDocument, DesignEndpoint, DesignMode, DesignNode, DesignNodeType, DesignPaint,
    DesignParagraph, DesignRun, DesignTextBox, round2,
};

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct MermaidError(pub String);

/// Caps so one import cannot stall the server.
pub const MAX_SOURCE: usize = 50_000;
pub const MAX_NODES: usize = 300;
pub const MAX_EDGES: usize = 600;
pub const MAX_LINE: usize = 2_000;

const FONT: f64 = 15.0;
const PAD_X: f64 = 20.0;
const PAD_Y: f64 = 14.0;
const LAYER_GAP: f64 = 56.0;
const NODE_GAP: f64 = 44.0;

const SUBGRAPH_PAD_TOP: f64 = 44.0;
const SUBGRAPH_PAD_LEFT: f64 = 20.0;
const SUBGRAPH_PAD_BOTTOM: f64 = 20.0;
const SUBGRAPH_PAD_RIGHT: f64 = 20.0;

const ROOT_PAD_TOP: f64 = 56.0;
const ROOT_PAD_LEFT: f64 = 32.0;
const ROOT_PAD_BOTTOM: f64 = 32.0;
const ROOT_PAD_RIGHT: f64 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChartDirection {
    Tb,
    Bt,
    Lr,
    Rl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChartNodeKind {
    Rect,
    Round,
    Stadium,
    Circle,
    Diamond,
    Hexagon,
    Cylinder,
    Flag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartNode {
    pub id: String,
    pub label: String,
    pub shape: ChartNodeKind,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub dash: bool,
    pub arrow: bool,
    pub thick: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartGroup {
    pub id: String,
    pub title: String,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chart {
    pub direction: ChartDirection,
    pub nodes: Vec<ChartNode>,
    pub edges: Vec<ChartEdge>,
    pub groups: Vec<ChartGroup>,
    pub warnings: Vec<String>,
}

const SHAPES: [(&str, &str, ChartNodeKind); 8] = [
    ("([", "])", ChartNodeKind::Stadium),
    ("((", "))", ChartNodeKind::Circle),
    ("[(", ")]", ChartNodeKind::Cylinder),
    ("{{", "}}", ChartNodeKind::Hexagon),
    ("[", "]", ChartNodeKind::Rect),
    ("(", ")", ChartNodeKind::Round),
    ("{", "}", ChartNodeKind::Diamond),
    (">", "]", ChartNodeKind::Flag),
];

fn fail(ln: usize, msg: &str, text: Option<&str>) -> MermaidError {
    match text {
        Some(t) if !t.is_empty() => {
            let snippet: String = t.trim().chars().take(60).collect();
            MermaidError(format!("line {}: {msg}: \"{snippet}\"", ln + 1))
        }
        _ => MermaidError(format!("line {}: {msg}", ln + 1)),
    }
}

fn strip_quotes(s: &str) -> &str {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn match_id(rest: &str) -> Option<&str> {
    let bytes = rest.as_bytes();
    let &first = bytes.first()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() && is_word_byte(bytes[i]) {
        i += 1;
    }
    while i + 1 < bytes.len() && bytes[i] == b'-' && is_word_byte(bytes[i + 1]) {
        i += 2;
        while i < bytes.len() && is_word_byte(bytes[i]) {
            i += 1;
        }
    }
    Some(&rest[..i])
}

struct EdgeMatch<'a> {
    consumed: usize,
    label: Option<&'a str>,
    dash: bool,
    arrow: bool,
    thick: bool,
}

fn match_edge(rest: &str) -> Option<EdgeMatch<'_>> {
    // 1. -. label .-> (guard against chained plain `-.->` / `-.-`)
    if !rest.starts_with("-.->")
        && !rest.starts_with("-.-")
        && let Some(after) = rest.strip_prefix("-.")
        && let Some(end) = after.find(".->")
    {
        let inner = &after[..end];
        if !inner.contains('.') && !inner.contains('|') {
            let trimmed = inner.trim();
            if !trimmed.is_empty() {
                return Some(EdgeMatch {
                    consumed: 2 + end + 3,
                    label: Some(trimmed),
                    dash: true,
                    arrow: true,
                    thick: false,
                });
            }
        }
    }
    // 2. == label ==> (guard against chained plain `==>`)
    if !rest.starts_with("==>")
        && let Some(after) = rest.strip_prefix("==")
        && let Some(end) = after.find("==>")
    {
        let inner = &after[..end];
        if !inner.contains('=') && !inner.contains('|') {
            let trimmed = inner.trim();
            if !trimmed.is_empty() {
                return Some(EdgeMatch {
                    consumed: 2 + end + 3,
                    label: Some(trimmed),
                    dash: false,
                    arrow: true,
                    thick: true,
                });
            }
        }
    }
    // 3. -- label --> (guard against chained plain `-->` / `---`)
    if !rest.starts_with("-->")
        && !rest.starts_with("---")
        && let Some(after) = rest.strip_prefix("--")
        && let Some(end) = after.find("-->")
    {
        let inner = &after[..end];
        if !inner.contains('-') && !inner.contains('|') && !inner.contains('>') {
            let trimmed = inner.trim();
            if !trimmed.is_empty() {
                return Some(EdgeMatch {
                    consumed: 2 + end + 3,
                    label: Some(trimmed),
                    dash: false,
                    arrow: true,
                    thick: false,
                });
            }
        }
    }
    // 4-8. Plain operators, longest first.
    if rest.starts_with("-.->") {
        return Some(EdgeMatch {
            consumed: 4,
            label: None,
            dash: true,
            arrow: true,
            thick: false,
        });
    }
    if rest.starts_with("-.-") {
        return Some(EdgeMatch {
            consumed: 3,
            label: None,
            dash: true,
            arrow: false,
            thick: false,
        });
    }
    if rest.starts_with("==>") {
        return Some(EdgeMatch {
            consumed: 3,
            label: None,
            dash: false,
            arrow: true,
            thick: true,
        });
    }
    if rest.starts_with("-->") {
        return Some(EdgeMatch {
            consumed: 3,
            label: None,
            dash: false,
            arrow: true,
            thick: false,
        });
    }
    if rest.starts_with("---") {
        return Some(EdgeMatch {
            consumed: 3,
            label: None,
            dash: false,
            arrow: false,
            thick: false,
        });
    }
    None
}

fn match_header(s: &str) -> Option<ChartDirection> {
    let mut parts = s.split_whitespace();
    let kw = parts.next()?;
    if kw != "flowchart" && kw != "graph" {
        return None;
    }
    let dir = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    match dir {
        "TD" | "TB" => Some(ChartDirection::Tb),
        "BT" => Some(ChartDirection::Bt),
        "LR" => Some(ChartDirection::Lr),
        "RL" => Some(ChartDirection::Rl),
        _ => None,
    }
}

fn match_ignored(s: &str) -> Option<&str> {
    for kw in ["classDef", "class", "style", "linkStyle", "click"] {
        if let Some(after) = s.strip_prefix(kw) {
            let boundary = after.as_bytes().first().is_none_or(|&b| !is_word_byte(b));
            if boundary {
                return Some(kw);
            }
        }
    }
    None
}

fn match_direction_stmt(s: &str) -> bool {
    if let Some(after) = s.strip_prefix("direction") {
        after.chars().next().is_some_and(char::is_whitespace)
    } else {
        false
    }
}

fn parse_subgraph(s: &str) -> Option<(String, String)> {
    let after_kw = s.strip_prefix("subgraph")?;
    if !after_kw.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let rest = after_kw.trim();
    if rest.is_empty() {
        return None;
    }

    // Pattern 1: ^subgraph\s+([A-Za-z_][\w-]*)\s*(?:\[\s*"?([^"\]]*)"?\s*\])?\s*$
    let bytes = rest.as_bytes();
    if bytes
        .first()
        .is_some_and(|&b| b.is_ascii_alphabetic() || b == b'_')
    {
        let mut id_end = 1;
        while id_end < bytes.len() && (is_word_byte(bytes[id_end]) || bytes[id_end] == b'-') {
            id_end += 1;
        }
        let raw_id = &rest[..id_end];
        let tail = rest[id_end..].trim();
        if tail.is_empty() {
            return Some((raw_id.to_string(), raw_id.to_string()));
        }
        if let Some(inner) = tail.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            let mut title = inner.trim();
            if let Some(t) = title.strip_prefix('"') {
                title = t;
            }
            if let Some(t) = title.strip_suffix('"') {
                title = t;
            }
            if !title.contains('"') && !title.contains(']') {
                let effective_title = if title.is_empty() { raw_id } else { title };
                return Some((raw_id.to_string(), effective_title.to_string()));
            }
        }
    }

    // Pattern 2: ^subgraph\s+"?([^"]+?)"?\s*$
    let mut name = rest;
    if let Some(t) = name.strip_prefix('"') {
        name = t;
    }
    if let Some(t) = name.strip_suffix('"') {
        name = t;
    }
    if name.is_empty() || name.contains('"') {
        return None;
    }
    let id = name.split_whitespace().collect::<Vec<_>>().join("_");
    Some((id, name.to_string()))
}

struct ParserState {
    nodes: Vec<ChartNode>,
    node_index: HashMap<String, usize>,
    edges: Vec<ChartEdge>,
    groups: Vec<ChartGroup>,
    warnings: Vec<String>,
    stack: Vec<String>,
}

impl ParserState {
    fn parse_node<'a>(
        &mut self,
        rest: &'a str,
        ln: usize,
    ) -> Result<(String, &'a str), MermaidError> {
        let Some(id_str) = match_id(rest) else {
            return Err(fail(ln, "expected a node id", Some(rest)));
        };
        let id = id_str.to_string();
        let mut rest = &rest[id.len()..];
        let mut label: Option<String> = None;
        let mut shape: Option<ChartNodeKind> = None;

        for (open, close, kind) in SHAPES {
            if !rest.starts_with(open) {
                continue;
            }
            let after_open = &rest[open.len()..];
            let Some(rel_end) = after_open.find(close) else {
                return Err(fail(
                    ln,
                    &format!("node {id} opens {open} but never closes it with {close}"),
                    Some(rest),
                ));
            };
            let raw = after_open[..rel_end].trim();
            label = Some(strip_quotes(raw).to_string());
            shape = Some(kind);
            rest = &after_open[rel_end + close.len()..];
            break;
        }

        if let Some(&idx) = self.node_index.get(&id) {
            if let Some(lbl) = label
                && let Some(existing) = self.nodes.get_mut(idx)
            {
                existing.label = if lbl.is_empty() { id.clone() } else { lbl };
                if let Some(sh) = shape {
                    existing.shape = sh;
                }
            }
        } else {
            if self.nodes.len() >= MAX_NODES {
                return Err(fail(ln, &format!("more than {MAX_NODES} nodes"), None));
            }
            let lbl = match label {
                Some(l) if !l.is_empty() => l,
                _ => id.clone(),
            };
            let idx = self.nodes.len();
            self.nodes.push(ChartNode {
                id: id.clone(),
                label: lbl,
                shape: shape.unwrap_or(ChartNodeKind::Rect),
                parent: self.stack.last().cloned(),
            });
            self.node_index.insert(id.clone(), idx);
        }

        Ok((id, rest.trim_start()))
    }

    fn parse_node_list<'a>(
        &mut self,
        mut rest: &'a str,
        ln: usize,
    ) -> Result<(Vec<String>, &'a str), MermaidError> {
        let mut ids = Vec::new();
        loop {
            let (id, next_rest) = self.parse_node(rest, ln)?;
            ids.push(id);
            rest = next_rest;
            if let Some(after_amp) = rest.strip_prefix('&') {
                rest = after_amp.trim_start();
            } else {
                return Ok((ids, rest));
            }
        }
    }

    fn parse_statement(&mut self, s: &str, ln: usize) -> Result<(), MermaidError> {
        let (mut from, mut rest) = self.parse_node_list(s, ln)?;
        while !rest.is_empty() {
            let Some(em) = match_edge(rest) else {
                return Err(fail(
                    ln,
                    "expected an edge (-->, ---, -.->, ==>) or the end of the line",
                    Some(rest),
                ));
            };
            let mut label = em.label.map(str::to_string);
            rest = rest[em.consumed..].trim_start();

            if let Some(after_pipe) = rest.strip_prefix('|')
                && let Some(end_pipe) = after_pipe.find('|')
            {
                let raw = after_pipe[..end_pipe].trim();
                label = Some(strip_quotes(raw).to_string());
                rest = after_pipe[end_pipe + 1..].trim_start();
            }

            if rest.is_empty() {
                return Err(fail(ln, "the edge has no target node", Some(s)));
            }

            let (targets, next_rest) = self.parse_node_list(rest, ln)?;
            let effective_label = label.filter(|l| !l.is_empty());
            for a in &from {
                for b in &targets {
                    if self.edges.len() >= MAX_EDGES {
                        return Err(fail(ln, &format!("more than {MAX_EDGES} edges"), None));
                    }
                    self.edges.push(ChartEdge {
                        from: a.clone(),
                        to: b.clone(),
                        label: effective_label.clone(),
                        dash: em.dash,
                        arrow: em.arrow,
                        thick: em.thick,
                    });
                }
            }
            from = targets;
            rest = next_rest;
        }
        Ok(())
    }
}

/// Parses the Mermaid flowchart subset; returns `MermaidError` naming the line and problem.
pub fn parse_flowchart(src: &str) -> Result<Chart, MermaidError> {
    if src.len() > MAX_SOURCE {
        return Err(MermaidError(format!(
            "the Mermaid text is {} characters; the cap is {MAX_SOURCE}",
            src.len()
        )));
    }

    let mut state = ParserState {
        nodes: Vec::new(),
        node_index: HashMap::new(),
        edges: Vec::new(),
        groups: Vec::new(),
        warnings: Vec::new(),
        stack: Vec::new(),
    };
    let mut direction: Option<ChartDirection> = None;

    for (ln, raw_line) in src.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.len() > MAX_LINE {
            return Err(fail(
                ln,
                &format!(
                    "the line is {} characters; the cap is {MAX_LINE}",
                    line.len()
                ),
                None,
            ));
        }
        let no_comment = match line.find("%%") {
            Some(idx) => &line[..idx],
            None => line,
        };
        for raw_stmt in no_comment.split(';') {
            let s = raw_stmt.trim();
            if s.is_empty() {
                continue;
            }
            if direction.is_none() {
                let Some(dir) = match_header(s) else {
                    return Err(fail(
                        ln,
                        "expected 'flowchart' or 'graph' and a direction (TD, TB, BT, LR or RL); only flowcharts can be imported",
                        Some(s),
                    ));
                };
                direction = Some(dir);
                continue;
            }
            if let Some(kw) = match_ignored(s) {
                state.warnings.push(format!(
                    "line {}: {kw} is ignored (styling isn't imported)",
                    ln + 1
                ));
                continue;
            }
            if let Some((id, title)) = parse_subgraph(s) {
                if state.groups.iter().any(|g| g.id == id) {
                    return Err(fail(ln, &format!("subgraph {id} is defined twice"), None));
                }
                state.groups.push(ChartGroup {
                    id: id.clone(),
                    title,
                    parent: state.stack.last().cloned(),
                });
                state.stack.push(id);
                continue;
            }
            if s == "end" {
                if state.stack.pop().is_none() {
                    return Err(fail(ln, "'end' without a subgraph", None));
                }
                continue;
            }
            if match_direction_stmt(s) {
                state.warnings.push(format!(
                    "line {}: direction inside a subgraph is ignored",
                    ln + 1
                ));
                continue;
            }
            state.parse_statement(s, ln)?;
        }
    }

    let Some(direction) = direction else {
        return Err(MermaidError(
            "line 1: the text is empty; expected 'flowchart LR' or similar".to_string(),
        ));
    };
    if let Some(unclosed) = state.stack.last() {
        return Err(MermaidError(format!("subgraph {unclosed} has no 'end'")));
    }
    if state.nodes.is_empty() {
        return Err(MermaidError("the flowchart has no nodes".to_string()));
    }
    for g in &state.groups {
        if state.node_index.contains_key(&g.id) {
            return Err(MermaidError(format!(
                "{} is both a node and a subgraph",
                g.id
            )));
        }
    }

    Ok(Chart {
        direction,
        nodes: state.nodes,
        edges: state.edges,
        groups: state.groups,
        warnings: state.warnings,
    })
}

fn diagram_fallback_color(mode: DesignMode, name: &str) -> &'static str {
    match mode {
        DesignMode::Dark => match name {
            "surface" => "#15141F",
            "surface-raised" => "#1B1A27",
            "border-strong" => "#2E2B3B",
            "text" => "#EEEDF3",
            "text-2" => "#CBC9D6",
            "text-secondary" => "#A4A1B3",
            "accent" => "#9B8CFF",
            "accent-soft" => "#9B8CFF26",
            _ => fallback_color(mode, name),
        },
        DesignMode::Light => match name {
            "surface" => "#FFFFFF",
            "surface-raised" => "#F6F5FA",
            "border-strong" => "#DEDAEA",
            "text" => "#17151F",
            "text-2" => "#3A3747",
            "text-secondary" => "#55526A",
            "accent" => "#5B4BD6",
            "accent-soft" => "#5B4BD61F",
            _ => fallback_color(mode, name),
        },
    }
}

fn token_or(design: &DesignDocument, name: &str) -> String {
    if let Some(ref tref) = design.tokens_ref
        && let Some(set) = design.token_sets.get(&tref.set)
        && let Some(tok) = set.modes.dark.get(name)
        && tok.kind == "color"
    {
        return format!("${name}");
    }
    diagram_fallback_color(design.mode, name).to_string()
}

fn size_of(n: &ChartNode) -> (f64, f64) {
    let w = measure(&n.label, 500, false, FONT) + 2.0 * PAD_X;
    let h = FONT * 1.2 + 2.0 * PAD_Y;
    match n.shape {
        ChartNodeKind::Diamond => ((w * 1.5).max(120.0), (h * 1.6).max(72.0)),
        ChartNodeKind::Circle => {
            let d = w.max(h);
            (d, d)
        }
        ChartNodeKind::Hexagon => (w + 24.0, h),
        _ => (w.max(96.0), h),
    }
}

fn shape_spec(kind: ChartNodeKind) -> (&'static str, Option<f64>, Option<&'static str>) {
    match kind {
        ChartNodeKind::Rect => ("roundRect", Some(6.0), None),
        ChartNodeKind::Round => ("roundRect", Some(14.0), None),
        ChartNodeKind::Stadium => ("roundRect", Some(999.0), None),
        ChartNodeKind::Circle => ("ellipse", None, None),
        ChartNodeKind::Diamond => ("diamond", None, None),
        ChartNodeKind::Hexagon => ("hexagon", None, None),
        ChartNodeKind::Cylinder => (
            "roundRect",
            Some(6.0),
            Some("cylinder drawn as a rectangle"),
        ),
        ChartNodeKind::Flag => (
            "roundRect",
            Some(0.0),
            Some("asymmetric shape drawn as a rectangle"),
        ),
    }
}

/// Laid-out tree item (either a subgraph container or a leaf node) with coordinates
/// relative to its parent container.
#[derive(Debug, Clone)]
struct LaidItem {
    is_group: bool,
    key: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    children: Vec<LaidItem>,
}

/// Find the direct child key (either `"g:<gid>"` or `"n:<nid>"`) of `container`
/// that contains the chart node `node_id`.
fn lift_to_container(
    node_id: &str,
    container: Option<&str>,
    node_parent: &HashMap<&str, Option<&str>>,
    group_parent: &HashMap<&str, Option<&str>>,
) -> Option<String> {
    let mut cur_parent = *node_parent.get(node_id)?;
    if cur_parent == container {
        return Some(format!("n:{node_id}"));
    }
    let mut cur_group = cur_parent?;
    let mut depth = 0usize;
    while depth <= group_parent.len() {
        let gp = group_parent.get(cur_group).copied().flatten();
        if gp == container {
            return Some(format!("g:{cur_group}"));
        }
        cur_parent = gp;
        cur_group = cur_parent?;
        depth += 1;
    }
    None
}

/// Recursive bottom-up Sugiyama layered layout for a container (`None` = root).
fn layout_container(
    container: Option<&str>,
    chart: &Chart,
    node_parent: &HashMap<&str, Option<&str>>,
    group_parent: &HashMap<&str, Option<&str>>,
) -> (f64, f64, Vec<LaidItem>) {
    let (pad_top, pad_left, pad_bottom, pad_right) = if container.is_some() {
        (
            SUBGRAPH_PAD_TOP,
            SUBGRAPH_PAD_LEFT,
            SUBGRAPH_PAD_BOTTOM,
            SUBGRAPH_PAD_RIGHT,
        )
    } else {
        (ROOT_PAD_TOP, ROOT_PAD_LEFT, ROOT_PAD_BOTTOM, ROOT_PAD_RIGHT)
    };

    // 1. Collect direct children: subgraphs (recursively laid out) then leaf nodes.
    let mut items: Vec<LaidItem> = Vec::new();
    let mut item_index: HashMap<String, usize> = HashMap::new();

    for g in &chart.groups {
        if g.parent.as_deref() == container {
            let (gw, gh, gkids) =
                layout_container(Some(g.id.as_str()), chart, node_parent, group_parent);
            let idx = items.len();
            item_index.insert(format!("g:{}", g.id), idx);
            items.push(LaidItem {
                is_group: true,
                key: g.id.clone(),
                x: 0.0,
                y: 0.0,
                w: round2(gw),
                h: round2(gh),
                children: gkids,
            });
        }
    }
    for n in &chart.nodes {
        if n.parent.as_deref() == container {
            let (nw, nh) = size_of(n);
            let idx = items.len();
            item_index.insert(format!("n:{}", n.id), idx);
            items.push(LaidItem {
                is_group: false,
                key: n.id.clone(),
                x: 0.0,
                y: 0.0,
                w: round2(nw),
                h: round2(nh),
                children: Vec::new(),
            });
        }
    }

    let n_items = items.len();
    if n_items == 0 {
        return (
            round2(pad_left + pad_right + 80.0),
            round2(pad_top + pad_bottom + 40.0),
            items,
        );
    }

    // 2. Build induced directed graph between direct children.
    let mut raw_adj: Vec<Vec<usize>> = vec![Vec::new(); n_items];
    let mut seen_edges: HashSet<(usize, usize)> = HashSet::new();
    let mut raw_indeg = vec![0usize; n_items];

    for e in &chart.edges {
        let Some(u_key) = lift_to_container(&e.from, container, node_parent, group_parent) else {
            continue;
        };
        let Some(v_key) = lift_to_container(&e.to, container, node_parent, group_parent) else {
            continue;
        };
        if let (Some(&u), Some(&v)) = (item_index.get(&u_key), item_index.get(&v_key))
            && u != v
            && seen_edges.insert((u, v))
        {
            raw_adj[u].push(v);
            raw_indeg[v] += 1;
        }
    }

    // 3. Cycle breaking via DFS (drop back-edges).
    let mut dag_adj: Vec<Vec<usize>> = vec![Vec::new(); n_items];
    let mut dag_rev: Vec<Vec<usize>> = vec![Vec::new(); n_items];
    let mut dag_indeg = vec![0usize; n_items];
    let mut state = vec![0u8; n_items]; // 0 = unvisited, 1 = on stack, 2 = done

    let mut dfs_order: Vec<usize> = (0..n_items).filter(|&i| raw_indeg[i] == 0).collect();
    for (i, &deg) in raw_indeg.iter().enumerate().take(n_items) {
        if deg > 0 {
            dfs_order.push(i);
        }
    }

    for start in dfs_order {
        if state[start] != 0 {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        state[start] = 1;
        while let Some((u, edge_idx)) = stack.last_mut() {
            let u_val = *u;
            if *edge_idx < raw_adj[u_val].len() {
                let v = raw_adj[u_val][*edge_idx];
                *edge_idx += 1;
                if state[v] == 1 {
                    // Back-edge: skip to break cycle.
                    continue;
                }
                dag_adj[u_val].push(v);
                dag_rev[v].push(u_val);
                dag_indeg[v] += 1;
                if state[v] == 0 {
                    state[v] = 1;
                    stack.push((v, 0));
                }
            } else {
                state[u_val] = 2;
                stack.pop();
            }
        }
    }

    // 4. Longest-path layer assignment via Kahn's topological sort.
    let mut indeg = dag_indeg.clone();
    let mut queue: VecDeque<usize> = (0..n_items).filter(|&i| indeg[i] == 0).collect();
    let mut topo = Vec::with_capacity(n_items);
    while let Some(u) = queue.pop_front() {
        topo.push(u);
        for &v in &dag_adj[u] {
            indeg[v] = indeg[v].saturating_sub(1);
            if indeg[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    let mut layer = vec![0usize; n_items];
    for &u in &topo {
        for &v in &dag_adj[u] {
            if layer[u] + 1 > layer[v] {
                layer[v] = layer[u] + 1;
            }
        }
    }
    // Pull source-only nodes right before their earliest successor so disconnected
    // roots feeding into a deep layer don't create unnecessary long edges.
    for &u in topo.iter().rev() {
        if dag_rev[u].is_empty() && !dag_adj[u].is_empty() {
            let min_succ = dag_adj[u].iter().map(|&v| layer[v]).min().unwrap_or(0);
            if min_succ > 0 {
                layer[u] = min_succ - 1;
            }
        }
    }

    let max_layer = layer.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (i, &l) in layer.iter().enumerate() {
        layers[l].push(i);
    }

    // 5. Crossing minimization (4 sweeps of barycenter heuristic).
    let mut pos = vec![0usize; n_items];
    let update_pos = |layers: &[Vec<usize>], pos: &mut [usize]| {
        for l in layers {
            for (idx, &node) in l.iter().enumerate() {
                pos[node] = idx;
            }
        }
    };
    update_pos(&layers, &mut pos);

    for _ in 0..4 {
        // Forward sweep
        for l in 1..layers.len() {
            let mut keyed: Vec<(f64, usize, usize)> = layers[l]
                .iter()
                .enumerate()
                .map(|(cur_idx, &u)| {
                    let mut sum = 0.0;
                    let mut cnt = 0usize;
                    for &p in &dag_rev[u] {
                        if layer[p] + 1 == l {
                            sum += pos[p] as f64;
                            cnt += 1;
                        }
                    }
                    let bary = if cnt > 0 {
                        sum / cnt as f64
                    } else {
                        cur_idx as f64
                    };
                    (bary, cur_idx, u)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            layers[l] = keyed.into_iter().map(|(_, _, u)| u).collect();
            update_pos(&layers, &mut pos);
        }
        // Backward sweep
        for l in (0..layers.len().saturating_sub(1)).rev() {
            let mut keyed: Vec<(f64, usize, usize)> = layers[l]
                .iter()
                .enumerate()
                .map(|(cur_idx, &u)| {
                    let mut sum = 0.0;
                    let mut cnt = 0usize;
                    for &s in &dag_adj[u] {
                        if layer[s] == l + 1 {
                            sum += pos[s] as f64;
                            cnt += 1;
                        }
                    }
                    let bary = if cnt > 0 {
                        sum / cnt as f64
                    } else {
                        cur_idx as f64
                    };
                    (bary, cur_idx, u)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            layers[l] = keyed.into_iter().map(|(_, _, u)| u).collect();
            update_pos(&layers, &mut pos);
        }
    }

    // 6. Coordinate assignment according to chart direction.
    let horizontal = matches!(chart.direction, ChartDirection::Lr | ChartDirection::Rl);
    let reversed = matches!(chart.direction, ChartDirection::Bt | ChartDirection::Rl);
    if reversed {
        layers.reverse();
    }

    let mut layer_pri: Vec<f64> = Vec::with_capacity(layers.len());
    let mut layer_sec: Vec<f64> = Vec::with_capacity(layers.len());
    let mut max_sec: f64 = 0.0;

    for l in &layers {
        let mut pri = 0.0_f64;
        let mut sec = 0.0_f64;
        for (idx, &u) in l.iter().enumerate() {
            let (p_sz, s_sz) = if horizontal {
                (items[u].w, items[u].h)
            } else {
                (items[u].h, items[u].w)
            };
            pri = pri.max(p_sz);
            if idx > 0 {
                sec += NODE_GAP;
            }
            sec += s_sz;
        }
        max_sec = max_sec.max(sec);
        layer_pri.push(pri);
        layer_sec.push(sec);
    }

    let mut cursor_pri = if horizontal { pad_left } else { pad_top };
    let sec_start = if horizontal { pad_top } else { pad_left };

    for (li, l) in layers.iter().enumerate() {
        let pri_thick = layer_pri[li];
        let mut cursor_sec = sec_start + (max_sec - layer_sec[li]) / 2.0;
        for &u in l {
            if horizontal {
                items[u].x = round2(cursor_pri + (pri_thick - items[u].w) / 2.0);
                items[u].y = round2(cursor_sec);
                cursor_sec += items[u].h + NODE_GAP;
            } else {
                items[u].x = round2(cursor_sec);
                items[u].y = round2(cursor_pri + (pri_thick - items[u].h) / 2.0);
                cursor_sec += items[u].w + NODE_GAP;
            }
        }
        cursor_pri += pri_thick;
        if li + 1 < layers.len() {
            cursor_pri += LAYER_GAP;
        }
    }

    let (total_w, total_h) = if horizontal {
        (
            round2(cursor_pri + pad_right),
            round2(pad_top + max_sec + pad_bottom),
        )
    } else {
        (
            round2(pad_left + max_sec + pad_right),
            round2(cursor_pri + pad_bottom),
        )
    };

    (total_w, total_h, items)
}

fn collect_abs_boxes(items: &[LaidItem], ox: f64, oy: f64, out: &mut HashMap<String, Box2D>) {
    for item in items {
        let ax = ox + item.x;
        let ay = oy + item.y;
        if item.is_group {
            collect_abs_boxes(&item.children, ax, ay, out);
        } else {
            out.insert(item.key.clone(), Box2D::new(ax, ay, item.w, item.h));
        }
    }
}

fn self_loop_points(b: Box2D) -> Vec<Pt2D> {
    let mid_y = b.y + b.h / 2.0;
    let mid_x = b.x + b.w / 2.0;
    vec![
        Pt2D::new(b.x + b.w, mid_y),
        Pt2D::new(b.x + b.w + STUB_LEN, mid_y),
        Pt2D::new(b.x + b.w + STUB_LEN, b.y - STUB_LEN),
        Pt2D::new(mid_x, b.y - STUB_LEN),
        Pt2D::new(mid_x, b.y),
    ]
}

struct BuildCtx<'a> {
    by_id: HashMap<&'a str, &'a ChartNode>,
    group_by_id: HashMap<&'a str, &'a ChartGroup>,
    nid: &'a HashMap<String, String>,
    gid: &'a HashMap<String, String>,
    design: &'a DesignDocument,
}

fn build_design_nodes(
    items: &[LaidItem],
    ctx: &BuildCtx<'_>,
    warned: &mut HashSet<ChartNodeKind>,
    warnings: &mut Vec<String>,
) -> Vec<DesignNode> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if item.is_group {
            if let Some(g) = ctx.group_by_id.get(item.key.as_str())
                && let Some(id) = ctx.gid.get(&g.id)
            {
                let mut sec = DesignNode::empty(id.clone(), DesignNodeType::Section);
                sec.name = Some(g.title.clone());
                sec.x = round2(item.x);
                sec.y = round2(item.y);
                sec.w = round2(item.w);
                sec.h = round2(item.h);
                sec.fill = Some(DesignPaint::Color(token_or(ctx.design, "surface-raised")));
                sec.children = Some(build_design_nodes(&item.children, ctx, warned, warnings));
                out.push(sec);
            }
        } else if let Some(n) = ctx.by_id.get(item.key.as_str())
            && let Some(id) = ctx.nid.get(&n.id)
        {
            let (shape_str, radius, warn_msg) = shape_spec(n.shape);
            if let Some(wmsg) = warn_msg
                && warned.insert(n.shape)
            {
                warnings.push(format!("{}: {wmsg}", n.id));
            }
            let is_diamond = n.shape == ChartNodeKind::Diamond;
            let mut sh = DesignNode::empty(id.clone(), DesignNodeType::Shape);
            sh.name = Some(n.label.clone());
            sh.shape = Some(shape_str.to_string());
            sh.x = round2(item.x);
            sh.y = round2(item.y);
            sh.w = round2(item.w);
            sh.h = round2(item.h);
            if let Some(r) = radius {
                sh.radius = Some(round2(r.min(item.h / 2.0)));
            }
            sh.fill = Some(DesignPaint::Color(token_or(
                ctx.design,
                if is_diamond { "accent-soft" } else { "surface" },
            )));
            sh.stroke = Some(token_or(
                ctx.design,
                if is_diamond {
                    "accent"
                } else {
                    "border-strong"
                },
            ));
            sh.stroke_width = Some(1.5);
            sh.shape_text = Some(DesignTextBox {
                valign: Some("middle".to_string()),
                paragraphs: vec![DesignParagraph {
                    align: Some("center".to_string()),
                    runs: vec![DesignRun {
                        text: n.label.clone(),
                        size: FONT,
                        weight: Some(500),
                        bold: None,
                        italic: None,
                        underline: None,
                        strike: None,
                        color: Some(token_or(ctx.design, "text")),
                        highlight: None,
                    }],
                    bullet: None,
                    level: None,
                    space_before: None,
                    line_spacing: None,
                }],
            });
            out.push(sh);
        }
    }
    out
}

/// Lays out a Mermaid flowchart with a pure-Rust layered Sugiyama layout and
/// returns one root `section` holding shapes, nested subgraph sections, and
/// orthogonally routed connectors, plus any import warnings.
pub fn import_flowchart(
    src: &str,
    design: &DesignDocument,
    mut next_id: impl FnMut() -> String,
    x: f64,
    y: f64,
    name: Option<&str>,
) -> Result<(DesignNode, Vec<String>), MermaidError> {
    let chart = parse_flowchart(src)?;
    let mut warnings = chart.warnings.clone();

    let mut nid: HashMap<String, String> = HashMap::with_capacity(chart.nodes.len());
    for n in &chart.nodes {
        nid.insert(n.id.clone(), next_id());
    }
    let mut gid: HashMap<String, String> = HashMap::with_capacity(chart.groups.len());
    for g in &chart.groups {
        gid.insert(g.id.clone(), next_id());
    }

    let node_parent: HashMap<&str, Option<&str>> = chart
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.parent.as_deref()))
        .collect();
    let group_parent: HashMap<&str, Option<&str>> = chart
        .groups
        .iter()
        .map(|g| (g.id.as_str(), g.parent.as_deref()))
        .collect();

    let (mut root_w, mut root_h, mut root_items) =
        layout_container(None, &chart, &node_parent, &group_parent);

    // Compute every leaf shape's box in the root section's local coordinate frame.
    let mut abs_boxes: HashMap<String, Box2D> = HashMap::with_capacity(chart.nodes.len());
    collect_abs_boxes(&root_items, 0.0, 0.0, &mut abs_boxes);

    // Route every connector orthogonally around all other shape boxes.
    let mut routed: Vec<Vec<Pt2D>> = Vec::with_capacity(chart.edges.len());
    let mut min_pt_x = f64::INFINITY;
    let mut min_pt_y = f64::INFINITY;
    let mut max_pt_x = f64::NEG_INFINITY;
    let mut max_pt_y = f64::NEG_INFINITY;

    for e in &chart.edges {
        let pts = match (abs_boxes.get(&e.from), abs_boxes.get(&e.to)) {
            (Some(&fb), Some(&tb)) => {
                if e.from == e.to {
                    self_loop_points(fb)
                } else {
                    let obstacles: Vec<Box2D> = chart
                        .nodes
                        .iter()
                        .filter(|n| n.id != e.from && n.id != e.to)
                        .filter_map(|n| abs_boxes.get(&n.id).copied())
                        .collect();
                    connector_path(fb, tb, None, None, "box", "box", false, None, &obstacles)
                }
            }
            _ => Vec::new(),
        };
        for p in &pts {
            min_pt_x = min_pt_x.min(p.x);
            min_pt_y = min_pt_y.min(p.y);
            max_pt_x = max_pt_x.max(p.x);
            max_pt_y = max_pt_y.max(p.y);
        }
        routed.push(pts);
    }

    // Expand root section bounds if any routed point extends near/beyond the edges,
    // shifting direct children and connector points together by an exact offset.
    const ROUTE_MARGIN: f64 = 16.0;
    let shift_x = if min_pt_x.is_finite() && min_pt_x < ROUTE_MARGIN {
        (ROUTE_MARGIN - min_pt_x).ceil()
    } else {
        0.0
    };
    let shift_y = if min_pt_y.is_finite() && min_pt_y < ROUTE_MARGIN {
        (ROUTE_MARGIN - min_pt_y).ceil()
    } else {
        0.0
    };
    if shift_x > 0.0 || shift_y > 0.0 {
        for item in &mut root_items {
            item.x = round2(item.x + shift_x);
            item.y = round2(item.y + shift_y);
        }
        for pts in &mut routed {
            for p in pts {
                p.x += shift_x;
                p.y += shift_y;
            }
        }
        root_w = round2(root_w + shift_x);
        root_h = round2(root_h + shift_y);
    }
    if max_pt_x.is_finite() && max_pt_x + shift_x + ROUTE_MARGIN > root_w {
        root_w = round2((max_pt_x + shift_x + ROUTE_MARGIN).ceil());
    }
    if max_pt_y.is_finite() && max_pt_y + shift_y + ROUTE_MARGIN > root_h {
        root_h = round2((max_pt_y + shift_y + ROUTE_MARGIN).ceil());
    }

    let ctx = BuildCtx {
        by_id: chart.nodes.iter().map(|n| (n.id.as_str(), n)).collect(),
        group_by_id: chart.groups.iter().map(|g| (g.id.as_str(), g)).collect(),
        nid: &nid,
        gid: &gid,
        design,
    };
    let mut warned: HashSet<ChartNodeKind> = HashSet::new();

    let mut children = build_design_nodes(&root_items, &ctx, &mut warned, &mut warnings);

    for (e, pts) in chart.edges.iter().zip(routed) {
        if let (Some(from_id), Some(to_id)) = (nid.get(&e.from), nid.get(&e.to)) {
            let mut conn = DesignNode::empty(next_id(), DesignNodeType::Connector);
            conn.from = Some(DesignEndpoint {
                node: from_id.clone(),
                anchor: None,
            });
            conn.to = Some(DesignEndpoint {
                node: to_id.clone(),
                anchor: None,
            });
            conn.stroke = Some(token_or(
                design,
                if e.thick { "text-2" } else { "text-secondary" },
            ));
            conn.stroke_width = Some(if e.thick { 3.0 } else { 1.5 });
            if e.dash {
                conn.dash = Some("dash".to_string());
            }
            if !e.arrow {
                conn.end_arrow = Some("none".to_string());
            }
            if let Some(ref lbl) = e.label {
                conn.label = Some(lbl.clone());
            }
            if pts.len() >= 2 {
                conn.points = Some(
                    pts.into_iter()
                        .map(|p| vec![round2(p.x), round2(p.y)])
                        .collect(),
                );
            }
            children.push(conn);
        }
    }

    let mut section = DesignNode::empty(next_id(), DesignNodeType::Section);
    section.name = Some(name.unwrap_or("Imported flowchart").to_string());
    section.x = round2(x);
    section.y = round2(y);
    section.w = round2(root_w);
    section.h = round2(root_h);
    section.fill = Some(DesignPaint::Color(token_or(design, "surface")));
    section.children = Some(children);

    Ok((section, warnings))
}
