//! `sequenceDiagram` parser and SVG renderer.

use std::collections::HashSet;

use super::scan::{EmMermaidSource, first_word, keyword, statements};
use super::svg::{
    FONT_SIZE, MermaidMarker, SMALL_SIZE, SvgBuilder, collapse, label_lines, line_height,
    lines_width, svg_num, text_width, unquote,
};
use super::{
    EmMermaidDrawing, EmMermaidError, EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme,
    MAX_ROWS,
};

#[derive(Debug, Clone)]
pub struct Participant {
    pub id: String,
    pub label: String,
    pub is_actor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageLine {
    Solid,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteSide {
    Left,
    Right,
    Over,
}

#[derive(Debug, Clone)]
pub enum SeqEvent {
    Message {
        from: usize,
        to: usize,
        text: String,
        line: MessageLine,
        start: Option<MermaidMarker>,
        end: Option<MermaidMarker>,
        activate: bool,
        deactivate: bool,
    },
    Note {
        over: Vec<usize>,
        side: NoteSide,
        text: String,
    },
    Activate(usize),
    Deactivate(usize),
    BlockStart {
        kind: String,
        label: String,
    },
    BlockDivider {
        label: String,
    },
    BlockEnd,
}

#[derive(Debug, Clone, Default)]
pub struct MermaidSequence {
    pub participants: Vec<Participant>,
    pub events: Vec<SeqEvent>,
    pub autonumber: bool,
    pub title: Option<String>,
}

impl MermaidSequence {
    const ARROWS: [(
        &'static str,
        MessageLine,
        Option<MermaidMarker>,
        Option<MermaidMarker>,
    ); 10] = [
        (
            "<<-->>",
            MessageLine::Dotted,
            Some(MermaidMarker::Arrow),
            Some(MermaidMarker::Arrow),
        ),
        (
            "<<->>",
            MessageLine::Solid,
            Some(MermaidMarker::Arrow),
            Some(MermaidMarker::Arrow),
        ),
        (
            "-->>",
            MessageLine::Dotted,
            None,
            Some(MermaidMarker::Arrow),
        ),
        ("->>", MessageLine::Solid, None, Some(MermaidMarker::Arrow)),
        ("--x", MessageLine::Dotted, None, Some(MermaidMarker::Cross)),
        ("-x", MessageLine::Solid, None, Some(MermaidMarker::Cross)),
        (
            "--)",
            MessageLine::Dotted,
            None,
            Some(MermaidMarker::OpenArrow),
        ),
        (
            "-)",
            MessageLine::Solid,
            None,
            Some(MermaidMarker::OpenArrow),
        ),
        ("-->", MessageLine::Dotted, None, None),
        ("->", MessageLine::Solid, None, None),
    ];

    const BOX_PAD_X: f64 = 14.0;
    const BOX_PAD_Y: f64 = 10.0;
    const MIN_BOX_WIDTH: f64 = 90.0;
    const GAP: f64 = 36.0;
    const ACTOR_FIGURE: f64 = 34.0;

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut s = Self {
            title: doc.title.clone(),
            ..Default::default()
        };
        let mut open: Vec<(bool, i64)> = Vec::new();

        for stmt in statements(&doc.lines, &doc.header_rest, doc.header_line) {
            let t = stmt.text.as_str();
            let (word, rest) = first_word(t);
            let lower = word.to_ascii_lowercase();
            if lower == "end" {
                let Some((drawn, _)) = open.pop() else {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "\"end\" without a block".into(),
                    });
                };
                if drawn {
                    s.events.push(SeqEvent::BlockEnd);
                }
                continue;
            }
            if lower == "box" {
                open.push((false, stmt.number));
                continue;
            }
            if matches!(
                lower.as_str(),
                "loop" | "alt" | "opt" | "par" | "critical" | "break" | "rect"
            ) {
                open.push((true, stmt.number));
                let label = if lower == "rect" {
                    String::new()
                } else {
                    collapse(&rest)
                };
                s.events.push(SeqEvent::BlockStart { kind: lower, label });
                continue;
            }
            if matches!(lower.as_str(), "else" | "and" | "option") {
                if !open.last().is_some_and(|&(drawn, _)| drawn) {
                    return Err(EmMermaidError::Syntax {
                        line: stmt.number,
                        message: format!("\"{word}\" outside a block"),
                    });
                }
                s.events.push(SeqEvent::BlockDivider {
                    label: collapse(&rest),
                });
                continue;
            }
            match lower.as_str() {
                "autonumber" => {
                    s.autonumber = !rest.eq_ignore_ascii_case("off");
                    continue;
                }
                "title" => {
                    let title = rest.strip_prefix(':').unwrap_or(&rest).trim().to_string();
                    s.title = Some(title);
                    continue;
                }
                "participant" | "actor" => {
                    s.declare(&rest, lower == "actor", stmt.number)?;
                    continue;
                }
                "create" => {
                    let (kind, decl) = first_word(&rest);
                    s.declare(&decl, kind.eq_ignore_ascii_case("actor"), stmt.number)?;
                    continue;
                }
                "destroy" | "links" | "link" | "properties" | "details" => continue,
                "activate" => {
                    let idx = s.index(&rest);
                    s.events.push(SeqEvent::Activate(idx));
                    continue;
                }
                "deactivate" => {
                    let idx = s.index(&rest);
                    s.events.push(SeqEvent::Deactivate(idx));
                    continue;
                }
                "note" => {
                    s.parse_note(&rest, stmt.number)?;
                    continue;
                }
                _ => {}
            }
            if t.starts_with("accTitle") || t.starts_with("accDescr") {
                continue;
            }
            s.parse_message(t, stmt.number)?;
        }

        if let Some(&(_, line)) = open.last() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "block isn't closed with end".into(),
            });
        }
        if s.events.len() > MAX_ROWS || s.participants.len() > 60 {
            return Err(EmMermaidError::TooLarge);
        }
        if s.participants.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "the diagram has no participants".into(),
            });
        }
        Ok(s)
    }

    fn declare(&mut self, decl: &str, actor: bool, line: i64) -> Result<(), EmMermaidError> {
        let (raw_id, label) = match decl.find(" as ") {
            Some(pos) => (decl[..pos].trim(), Some(decl[pos + 4..].trim())),
            None => (decl.trim(), None),
        };
        let id = unquote(raw_id);
        if id.is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a participant needs a name".into(),
            });
        }
        let i = self.index(&id);
        self.participants[i].is_actor = actor;
        if let Some(l) = label {
            self.participants[i].label = unquote(l);
        }
        Ok(())
    }

    fn index(&mut self, raw_id: &str) -> usize {
        let id = unquote(raw_id);
        if let Some(i) = self.participants.iter().position(|p| p.id == id) {
            return i;
        }
        self.participants.push(Participant {
            id: id.clone(),
            label: id,
            is_actor: false,
        });
        self.participants.len() - 1
    }

    fn parse_note(&mut self, rest: &str, line: i64) -> Result<(), EmMermaidError> {
        let Some(colon) = rest.find(':') else {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a note needs \": text\"".into(),
            });
        };
        let text = rest[colon + 1..].trim().to_string();
        let place = rest[..colon].trim();
        let (side, targets) = if let Some(r) = keyword(place, "right of") {
            (NoteSide::Right, r)
        } else if let Some(r) = keyword(place, "left of") {
            (NoteSide::Left, r)
        } else if let Some(r) = keyword(place, "over") {
            (NoteSide::Over, r)
        } else {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a note goes left of, right of or over a participant".into(),
            });
        };
        let ids: Vec<String> = targets
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if ids.is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a note needs a participant".into(),
            });
        }
        let over: Vec<usize> = ids.iter().map(|id| self.index(id)).collect();
        self.events.push(SeqEvent::Note { over, side, text });
        Ok(())
    }

    fn parse_message(&mut self, t: &str, line: i64) -> Result<(), EmMermaidError> {
        let (head, text) = match t.find(':') {
            Some(colon) => (&t[..colon], t[colon + 1..].trim().to_string()),
            None => (t, String::new()),
        };
        type ArrowMatch = (
            usize,
            usize,
            MessageLine,
            Option<MermaidMarker>,
            Option<MermaidMarker>,
        );
        let mut best: Option<ArrowMatch> = None;
        for &(spelling, kind, start, end) in &Self::ARROWS {
            if let Some(pos) = head.find(spelling)
                && best.is_none_or(|(b_pos, _, _, _, _)| pos < b_pos)
            {
                best = Some((pos, pos + spelling.len(), kind, start, end));
            }
        }
        let Some((a_start, a_end, msg_line, start_m, end_m)) = best else {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected a message like A->>B: text".into(),
            });
        };
        let from = head[..a_start].trim();
        let mut to = head[a_end..].trim();
        let mut activate = false;
        let mut deactivate = false;
        if let Some(rest) = to.strip_prefix('+') {
            activate = true;
            to = rest.trim();
        } else if let Some(rest) = to.strip_prefix('-') {
            deactivate = true;
            to = rest.trim();
        }
        if from.is_empty()
            || to.is_empty()
            || (from.contains(' ') && !from.starts_with('"'))
            || (to.contains(' ') && !to.starts_with('"'))
        {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected a message like A->>B: text".into(),
            });
        }
        let a = self.index(from);
        let b = self.index(to);
        self.events.push(SeqEvent::Message {
            from: a,
            to: b,
            text,
            line: msg_line,
            start: start_m,
            end: end_m,
            activate,
            deactivate,
        });
        Ok(())
    }

    pub fn draw(&self, theme: &EmMermaidTheme) -> EmMermaidDrawing {
        let lh = line_height(FONT_SIZE);
        let small = line_height(SMALL_SIZE);
        let labels: Vec<Vec<String>> = self
            .participants
            .iter()
            .map(|p| label_lines(&p.label))
            .collect();
        let widths: Vec<f64> = labels
            .iter()
            .map(|ls| {
                (lines_width(ls, FONT_SIZE, false) + Self::BOX_PAD_X * 2.0).max(Self::MIN_BOX_WIDTH)
            })
            .collect();
        let max_lines = labels.iter().map(Vec::len).max().unwrap_or(1) as f64;
        let box_height = max_lines * lh + Self::BOX_PAD_Y * 2.0;
        let header_height = if self.participants.iter().any(|p| p.is_actor) {
            box_height.max(Self::ACTOR_FIGURE + lh + 6.0)
        } else {
            box_height
        };

        let mut centers = vec![widths[0] / 2.0];
        for i in 1..self.participants.len() {
            let prev = centers[i - 1];
            centers.push(prev + widths[i - 1] / 2.0 + Self::GAP + widths[i] / 2.0);
        }

        let require = |centers: &mut [f64], a: usize, b: usize, dist: f64| {
            let lo = a.min(b);
            let hi = a.max(b);
            let have = centers[hi] - centers[lo];
            if have < dist {
                let delta = dist - have;
                for c in &mut centers[hi..] {
                    *c += delta;
                }
            }
        };

        let mut right_room = widths.last().copied().unwrap_or(0.0) / 2.0;
        let mut left_room = widths.first().copied().unwrap_or(0.0) / 2.0;
        let number_room = if self.autonumber { 22.0 } else { 0.0 };

        for e in &self.events {
            match e {
                SeqEvent::Message { from, to, text, .. } => {
                    let w = lines_width(&label_lines(text), FONT_SIZE, false) + 24.0 + number_room;
                    if from == to {
                        let need = w + 30.0;
                        if from + 1 < centers.len() {
                            require(&mut centers, *from, from + 1, need);
                        } else {
                            right_room = right_room.max(need);
                        }
                    } else {
                        require(&mut centers, *from, *to, w);
                    }
                }
                SeqEvent::Note { over, side, text } => {
                    let w = lines_width(&label_lines(text), SMALL_SIZE, false) + 20.0;
                    let lo = over.iter().copied().min().unwrap_or(0);
                    let hi = over.iter().copied().max().unwrap_or(0);
                    match side {
                        NoteSide::Over if lo != hi => require(&mut centers, lo, hi, w - 40.0),
                        NoteSide::Over => {}
                        NoteSide::Right => {
                            if hi + 1 < centers.len() {
                                require(&mut centers, hi, hi + 1, w + 20.0);
                            } else {
                                right_room = right_room.max(w + 14.0);
                            }
                        }
                        NoteSide::Left => {
                            if lo > 0 {
                                require(&mut centers, lo - 1, lo, w + 20.0);
                            } else {
                                left_room = left_room.max(w + 14.0);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for e in &self.events {
            if let SeqEvent::Note {
                over,
                side: NoteSide::Over,
                text,
            } = e
            {
                let uniq: HashSet<usize> = over.iter().copied().collect();
                if over.len() == 1 || uniq.len() == 1 {
                    let w = lines_width(&label_lines(text), SMALL_SIZE, false) + 20.0;
                    if over[0] == 0 {
                        left_room = left_room.max(w / 2.0);
                    }
                    if over[0] + 1 == centers.len() {
                        right_room = right_room.max(w / 2.0);
                    }
                }
            }
        }
        let shift = left_room + 8.0;
        for c in &mut centers {
            *c += shift;
        }
        let content_width = centers.last().copied().unwrap_or(0.0) + right_room + 8.0;

        enum FgOp {
            SelfMsg {
                pts: Vec<EmMermaidPoint>,
                dash: Option<&'static str>,
                start: Option<MermaidMarker>,
                end: Option<MermaidMarker>,
                lines: Vec<String>,
                x: f64,
                label_top: f64,
                number: Option<(usize, EmMermaidPoint)>,
            },
            Msg {
                p1: EmMermaidPoint,
                p2: EmMermaidPoint,
                dash: Option<&'static str>,
                start: Option<MermaidMarker>,
                end: Option<MermaidMarker>,
                lines: Vec<String>,
                mid: f64,
                label_top: f64,
                number: Option<(usize, EmMermaidPoint)>,
            },
            Note {
                rect: EmMermaidRect,
                lines: Vec<String>,
            },
        }

        struct OpenBlock {
            kind: String,
            label: String,
            top: f64,
            dividers: Vec<(f64, String)>,
            lo: usize,
            hi: usize,
        }
        struct DrawnBlock {
            kind: String,
            label: String,
            top: f64,
            bottom: f64,
            dividers: Vec<(f64, String)>,
            lo: usize,
            hi: usize,
            depth: usize,
        }

        let mut foreground: Vec<FgOp> = Vec::new();
        let mut y = header_height + 20.0;
        let mut active: Vec<Vec<f64>> = vec![Vec::new(); self.participants.len()];
        let mut activations: Vec<(usize, f64, f64, usize)> = Vec::new();
        let mut blocks: Vec<OpenBlock> = Vec::new();
        let mut drawn_blocks: Vec<DrawnBlock> = Vec::new();
        let mut number = 0usize;

        let touch = |blocks: &mut [OpenBlock], cols: &[usize]| {
            if let (Some(&mn), Some(&mx)) = (cols.iter().min(), cols.iter().max()) {
                for b in blocks.iter_mut() {
                    b.lo = b.lo.min(mn);
                    b.hi = b.hi.max(mx);
                }
            }
        };
        let edge_x = |active: &[Vec<f64>], centers: &[f64], p: usize, towards: f64| -> f64 {
            let depth = active[p].len() as f64;
            if depth == 0.0 {
                centers[p]
            } else {
                let sign = if towards >= centers[p] { 1.0 } else { -1.0 };
                centers[p] + sign * (5.0 * depth)
            }
        };

        for e in &self.events {
            match e {
                SeqEvent::Message {
                    from,
                    to,
                    text,
                    line,
                    start,
                    end,
                    activate,
                    deactivate,
                } => {
                    let (a, b) = (*from, *to);
                    touch(&mut blocks, &[a, b]);
                    let lines: Vec<String> = label_lines(text)
                        .into_iter()
                        .filter(|l| !l.is_empty())
                        .collect();
                    number += 1;
                    let dash = (*line == MessageLine::Dotted).then_some("5 4");
                    let label_top = y;
                    y += lh * lines.len() as f64 + 4.0;
                    let row_y = y;
                    if a == b {
                        let x = edge_x(&active, &centers, a, centers[a] + 1.0);
                        let pts = vec![
                            EmMermaidPoint { x, y: row_y },
                            EmMermaidPoint {
                                x: x + 40.0,
                                y: row_y,
                            },
                            EmMermaidPoint {
                                x: x + 40.0,
                                y: row_y + 22.0,
                            },
                            EmMermaidPoint { x, y: row_y + 22.0 },
                        ];
                        foreground.push(FgOp::SelfMsg {
                            pts,
                            dash,
                            start: *start,
                            end: *end,
                            lines,
                            x,
                            label_top,
                            number: self
                                .autonumber
                                .then_some((number, EmMermaidPoint { x, y: row_y })),
                        });
                        y += 22.0;
                    } else {
                        let x1 = edge_x(&active, &centers, a, centers[b]);
                        if *activate {
                            active[b].push(row_y);
                        }
                        let x2 = edge_x(&active, &centers, b, centers[a]);
                        let mid = (centers[a] + centers[b]) / 2.0;
                        foreground.push(FgOp::Msg {
                            p1: EmMermaidPoint { x: x1, y: row_y },
                            p2: EmMermaidPoint { x: x2, y: row_y },
                            dash,
                            start: *start,
                            end: *end,
                            lines,
                            mid,
                            label_top,
                            number: self
                                .autonumber
                                .then_some((number, EmMermaidPoint { x: x1, y: row_y })),
                        });
                    }
                    if *deactivate && let Some(top) = active[a].pop() {
                        activations.push((a, top, y, active[a].len()));
                    }
                    y += 18.0;
                }
                SeqEvent::Note { over, side, text } => {
                    touch(&mut blocks, over);
                    let lines = label_lines(text);
                    let w = lines_width(&lines, SMALL_SIZE, false) + 20.0;
                    let h = small * lines.len() as f64 + 12.0;
                    let lo = over.iter().copied().min().unwrap_or(0);
                    let hi = over.iter().copied().max().unwrap_or(0);
                    let r = match side {
                        NoteSide::Over => {
                            let left = centers[lo] - if lo == hi { 0.0 } else { 30.0 };
                            let right = centers[hi] + if lo == hi { 0.0 } else { 30.0 };
                            let width = w.max(right - left);
                            EmMermaidRect {
                                x: (left + right) / 2.0 - width / 2.0,
                                y,
                                width,
                                height: h,
                            }
                        }
                        NoteSide::Right => EmMermaidRect {
                            x: centers[hi] + 12.0,
                            y,
                            width: w,
                            height: h,
                        },
                        NoteSide::Left => EmMermaidRect {
                            x: centers[lo] - 12.0 - w,
                            y,
                            width: w,
                            height: h,
                        },
                    };
                    foreground.push(FgOp::Note { rect: r, lines });
                    y += h + 14.0;
                }
                SeqEvent::Activate(p) => {
                    active[*p].push(y - 10.0);
                }
                SeqEvent::Deactivate(p) => {
                    if let Some(s) = active[*p].pop() {
                        activations.push((*p, s, y - 10.0, active[*p].len()));
                    }
                }
                SeqEvent::BlockStart { kind, label } => {
                    blocks.push(OpenBlock {
                        kind: kind.clone(),
                        label: label.clone(),
                        top: y,
                        dividers: Vec::new(),
                        lo: usize::MAX,
                        hi: 0,
                    });
                    y += if kind == "rect" { 10.0 } else { lh + 14.0 };
                }
                SeqEvent::BlockDivider { label } => {
                    if let Some(top) = blocks.last_mut() {
                        top.dividers.push((y, label.clone()));
                        y += lh + 10.0;
                    }
                }
                SeqEvent::BlockEnd => {
                    if let Some(b) = blocks.pop() {
                        let depth = blocks.len();
                        let lo = b.lo;
                        let hi = b.hi;
                        drawn_blocks.push(DrawnBlock {
                            kind: b.kind,
                            label: b.label,
                            top: b.top,
                            bottom: y,
                            dividers: b.dividers,
                            lo,
                            hi,
                            depth,
                        });
                        if lo <= hi {
                            touch(&mut blocks, &[lo, hi]);
                        }
                        y += 12.0;
                    }
                }
            }
        }
        for (p, stack) in active.iter_mut().enumerate() {
            while let Some(s) = stack.pop() {
                activations.push((p, s, y - 6.0, stack.len()));
            }
        }
        let lifeline_end = y + 6.0;
        let total_height = lifeline_end + header_height;

        let mut svg = SvgBuilder::new(theme.clone());
        let size = svg.begin_diagram(
            EmMermaidSize {
                width: content_width,
                height: total_height,
            },
            self.title.as_deref(),
            16.0,
        );

        drawn_blocks.sort_by_key(|b| b.depth);
        let mut block_label_rects: Vec<(EmMermaidRect, &DrawnBlock)> = Vec::new();
        for b in &drawn_blocks {
            let (lo, hi) = if b.lo <= b.hi {
                (b.lo, b.hi)
            } else {
                (0, self.participants.len() - 1)
            };
            let inset = b.depth as f64 * 6.0;
            let left = centers[lo] - widths[lo] / 2.0 + inset - 4.0;
            let right = centers[hi] + widths[hi] / 2.0 - inset + 4.0;
            let r = EmMermaidRect {
                x: left,
                y: b.top,
                width: right - left,
                height: b.bottom - b.top,
            };
            if b.kind == "rect" {
                let fill = theme.series_color(b.depth as isize + 1).to_string();
                svg.rect(r, 3.0, &fill, None, None, None, Some(0.1));
                continue;
            }
            svg.rect(r, 0.0, "none", Some(&theme.muted), Some(1.0), None, None);
            for &(dy, _) in &b.dividers {
                svg.line(
                    EmMermaidPoint { x: r.x, y: dy },
                    EmMermaidPoint {
                        x: r.max_x(),
                        y: dy,
                    },
                    &theme.muted,
                    1.0,
                    Some("4 3"),
                );
            }
            block_label_rects.push((r, b));
        }

        for &c in &centers {
            svg.line(
                EmMermaidPoint {
                    x: c,
                    y: header_height,
                },
                EmMermaidPoint {
                    x: c,
                    y: lifeline_end,
                },
                &theme.muted,
                1.0,
                Some("3 3"),
            );
        }
        activations.sort_by_key(|a| (a.0, a.3, a.1.to_bits()));
        for &(p, top, bottom, depth) in &activations {
            let x = centers[p] - 5.0 + depth as f64 * 5.0;
            svg.rect(
                EmMermaidRect {
                    x,
                    y: top,
                    width: 10.0,
                    height: (bottom - top).max(8.0),
                },
                0.0,
                &theme.node_fill,
                Some(&theme.node_stroke),
                Some(1.0),
                None,
                None,
            );
        }
        for (r, b) in block_label_rects {
            let tag = &b.kind;
            let tag_w = text_width(tag, SMALL_SIZE, true, false) + 16.0;
            svg.polygon(
                &[
                    EmMermaidPoint { x: r.x, y: r.y },
                    EmMermaidPoint {
                        x: r.x + tag_w,
                        y: r.y,
                    },
                    EmMermaidPoint {
                        x: r.x + tag_w,
                        y: r.y + small + 2.0,
                    },
                    EmMermaidPoint {
                        x: r.x + tag_w - 6.0,
                        y: r.y + small + 8.0,
                    },
                    EmMermaidPoint {
                        x: r.x,
                        y: r.y + small + 8.0,
                    },
                ],
                &theme.node_fill,
                Some(&theme.muted),
                Some(1.0),
                None,
            );
            svg.text(
                tag,
                r.x + 8.0,
                r.y + (small + 8.0) / 2.0,
                "start",
                SMALL_SIZE,
                true,
                false,
                false,
                None,
            );
            if !b.label.is_empty() {
                svg.text(
                    &format!("[{}]", b.label),
                    r.x + tag_w + 8.0,
                    r.y + (small + 8.0) / 2.0,
                    "start",
                    SMALL_SIZE,
                    true,
                    false,
                    false,
                    None,
                );
            }
            for (dy, label) in &b.dividers {
                if !label.is_empty() {
                    svg.text(
                        &format!("[{label}]"),
                        r.mid_x(),
                        dy + lh / 2.0 + 3.0,
                        "middle",
                        SMALL_SIZE,
                        true,
                        false,
                        false,
                        None,
                    );
                }
            }
        }

        let mut frames = Vec::new();
        for (i, p) in self.participants.iter().enumerate() {
            for top in [0.0, lifeline_end] {
                let r = EmMermaidRect {
                    x: centers[i] - widths[i] / 2.0,
                    y: top,
                    width: widths[i],
                    height: header_height,
                };
                Self::draw_head(&mut svg, p, &labels[i], r, theme);
                if top == 0.0 {
                    frames.push(r);
                }
            }
        }

        for op in foreground {
            match op {
                FgOp::SelfMsg {
                    pts,
                    dash,
                    start,
                    end,
                    lines,
                    x,
                    label_top,
                    number,
                } => {
                    svg.edge(&pts, &theme.text, 1.5, dash, start, end);
                    svg.lines(&lines, x + 46.0, label_top, "start", FONT_SIZE, false, None);
                    if let Some((n, pt)) = number {
                        Self::draw_number(&mut svg, n, pt, theme);
                    }
                }
                FgOp::Msg {
                    p1,
                    p2,
                    dash,
                    start,
                    end,
                    lines,
                    mid,
                    label_top,
                    number,
                } => {
                    svg.edge(&[p1, p2], &theme.text, 1.5, dash, start, end);
                    svg.lines(&lines, mid, label_top, "middle", FONT_SIZE, false, None);
                    if let Some((n, pt)) = number {
                        Self::draw_number(&mut svg, n, pt, theme);
                    }
                }
                FgOp::Note { rect, lines } => {
                    svg.rect(
                        rect,
                        2.0,
                        &theme.note_fill,
                        Some(&theme.note_stroke),
                        Some(1.0),
                        None,
                        None,
                    );
                    svg.lines(
                        &lines,
                        rect.mid_x(),
                        rect.y + 6.0,
                        "middle",
                        SMALL_SIZE,
                        false,
                        None,
                    );
                }
            }
        }
        svg.end_diagram();

        EmMermaidDrawing {
            svg: svg.document(size, self.title.as_deref()),
            node_frames: frames,
            texts: svg.texts,
        }
    }

    fn draw_head(
        svg: &mut SvgBuilder,
        p: &Participant,
        lines: &[String],
        r: EmMermaidRect,
        theme: &EmMermaidTheme,
    ) {
        let lh = line_height(FONT_SIZE);
        if !p.is_actor {
            svg.rect(
                r,
                3.0,
                &theme.node_fill,
                Some(&theme.node_stroke),
                Some(1.5),
                None,
                None,
            );
            svg.lines(
                lines,
                r.mid_x(),
                r.mid_y() - lh * lines.len() as f64 / 2.0,
                "middle",
                FONT_SIZE,
                false,
                None,
            );
            return;
        }
        let cx = r.mid_x();
        let top = r.y + 2.0;
        let stroke = &theme.node_stroke;
        svg.add(
            "circle",
            &[
                ("cx", Some(svg_num(cx))),
                ("cy", Some(svg_num(top + 6.0))),
                ("r", Some("6".to_string())),
                ("fill", Some(theme.node_fill.clone())),
                ("stroke", Some(stroke.clone())),
                ("stroke-width", Some("1.5".to_string())),
            ],
        );
        let d = format!(
            "M{},{} L{},{} M{},{} L{},{} M{},{} L{},{} L{},{}",
            svg_num(cx),
            svg_num(top + 12.0),
            svg_num(cx),
            svg_num(top + 24.0),
            svg_num(cx - 10.0),
            svg_num(top + 16.0),
            svg_num(cx + 10.0),
            svg_num(top + 16.0),
            svg_num(cx - 8.0),
            svg_num(top + 32.0),
            svg_num(cx),
            svg_num(top + 24.0),
            svg_num(cx + 8.0),
            svg_num(top + 32.0)
        );
        svg.path(&d, "none", Some(stroke), Some(1.5), None, None, None);
        svg.lines(
            lines,
            cx,
            top + Self::ACTOR_FIGURE + 2.0,
            "middle",
            FONT_SIZE,
            false,
            None,
        );
    }

    fn draw_number(svg: &mut SvgBuilder, n: usize, p: EmMermaidPoint, theme: &EmMermaidTheme) {
        svg.add(
            "circle",
            &[
                ("cx", Some(svg_num(p.x))),
                ("cy", Some(svg_num(p.y))),
                ("r", Some("8".to_string())),
                ("fill", Some(theme.node_stroke.clone())),
            ],
        );
        svg.text(
            &n.to_string(),
            p.x,
            p.y,
            "middle",
            10.0,
            true,
            false,
            false,
            Some(&theme.background),
        );
    }
}
