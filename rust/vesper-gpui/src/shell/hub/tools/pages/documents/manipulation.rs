use super::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

pub(in crate::shell::hub::tools::pages) enum LayerEdit {
    Structure(Value),
    Text(String),
    Geometry(
        usize,
        &'static str,
        Option<Value>,
        &'static str,
        Option<Value>,
    ),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(in crate::shell) enum CanvasTool {
    #[default]
    Select,
    Hand,
    Frame,
    Rect,
    Ellipse,
    Line,
    Pen,
    Text,
    Sticky,
    Section,
    Connector,
    SlideShape(sl::SlShapeKind),
}

pub(super) fn shape_label(kind: sl::SlShapeKind) -> &'static str {
    use sl::SlShapeKind::*;
    match kind {
        Rect => "Rectangle",
        RoundRect => "Rounded Rect",
        Ellipse => "Ellipse",
        Triangle => "Triangle",
        RtTriangle => "Right Triangle",
        Diamond => "Diamond",
        Pentagon => "Pentagon",
        Hexagon => "Hexagon",
        Octagon => "Octagon",
        RightArrow => "Right Arrow",
        LeftArrow => "Left Arrow",
        UpArrow => "Up Arrow",
        DownArrow => "Down Arrow",
        Chevron => "Chevron",
        HomePlate => "Home Plate",
        WedgeRectCallout => "Rect Callout",
        WedgeRoundRectCallout => "Round Callout",
        Star5 => "5-Point Star",
        Plus => "Plus",
        Donut => "Donut",
        Heart => "Heart",
    }
}

pub(super) fn shape_serde_name(kind: sl::SlShapeKind) -> &'static str {
    use sl::SlShapeKind::*;
    match kind {
        Rect => "rect",
        RoundRect => "roundRect",
        Ellipse => "ellipse",
        Triangle => "triangle",
        RtTriangle => "rtTriangle",
        Diamond => "diamond",
        Pentagon => "pentagon",
        Hexagon => "hexagon",
        Octagon => "octagon",
        RightArrow => "rightArrow",
        LeftArrow => "leftArrow",
        UpArrow => "upArrow",
        DownArrow => "downArrow",
        Chevron => "chevron",
        HomePlate => "homePlate",
        WedgeRectCallout => "wedgeRectCallout",
        WedgeRoundRectCallout => "wedgeRoundRectCallout",
        Star5 => "star5",
        Plus => "plus",
        Donut => "donut",
        Heart => "heart",
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Handle8 {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

impl Handle8 {
    pub(super) const ALL: [Self; 8] = [
        Self::Nw,
        Self::N,
        Self::Ne,
        Self::E,
        Self::Se,
        Self::S,
        Self::Sw,
        Self::W,
    ];
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Nw => "handle-nw",
            Self::N => "handle-n",
            Self::Ne => "handle-ne",
            Self::E => "handle-e",
            Self::Se => "handle-se",
            Self::S => "handle-s",
            Self::Sw => "handle-sw",
            Self::W => "handle-w",
        }
    }
    fn cursor(self) -> CursorStyle {
        match self {
            Self::Nw | Self::Se => CursorStyle::ResizeUpLeftDownRight,
            Self::Ne | Self::Sw => CursorStyle::ResizeUpRightDownLeft,
            Self::N | Self::S => CursorStyle::ResizeUpDown,
            Self::E | Self::W => CursorStyle::ResizeLeftRight,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(in crate::shell) enum InspectorTab {
    #[default]
    Properties,
    Theme,
    Prototype,
    Inspect,
    Review,
    Chat,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum InspectCodeTarget {
    #[default]
    Css,
    Tailwind,
    React,
}

impl InspectCodeTarget {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Css => "css",
            Self::Tailwind => "tailwind",
            Self::React => "react",
        }
    }
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Css => "CSS",
            Self::Tailwind => "Tailwind",
            Self::React => "React",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum ReviewViewMode {
    #[default]
    Overlay,
    After,
    Before,
}

impl ReviewViewMode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Overlay => "Overlay",
            Self::After => "After",
            Self::Before => "Before",
        }
    }
}

#[derive(Clone)]
pub(super) struct InlineTextEdit {
    pub node_id: String,
    pub editor: Entity<TextareaState>,
    pub frame: (f32, f32, f32, f32),
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub align: String,
    pub color: String,
}

#[derive(Clone)]
pub(super) enum ActiveCanvasDrag {
    Pan {
        start_screen: (f32, f32),
        start_pan: (f32, f32),
    },
    Move {
        start_canvas: (f32, f32),
        snapshot: Value,
        initial_boxes: HashMap<String, (f32, f32, f32, f32)>,
        moved: bool,
    },
    Resize {
        node_id: String,
        handle: Handle8,
        start_canvas: (f32, f32),
        snapshot: Value,
        start_frame: (f32, f32, f32, f32),
        moved: bool,
    },
    Marquee {
        start_canvas: (f32, f32),
        current_canvas: (f32, f32),
    },
    Create {
        tool: CanvasTool,
        start_canvas: (f32, f32),
        current_canvas: (f32, f32),
    },
}

#[derive(Default)]
pub(in crate::shell) struct CanvasState {
    pub(super) compact_rail: bool,
    pub(super) compact_inspector: bool,
    pub(in crate::shell) selected: Option<usize>,
    pub(in crate::shell) selected_ids: Vec<String>,
    pub(in crate::shell::hub::tools::pages) undo: Vec<LayerEdit>,
    pub(in crate::shell::hub::tools::pages) redo: Vec<(Value, String)>,
    pub(in crate::shell::hub::tools::pages) autosave_epoch: u64,
    pub(in crate::shell) bounds: Option<(f32, f32, f32, f32)>,
    pub(in crate::shell) zoom: Option<f32>,
    pub(super) pan: (f32, f32),
    pub(super) tool: CanvasTool,
    pub(super) active_drag: Option<ActiveCanvasDrag>,
    pub(super) marquee: Option<(f32, f32, f32, f32)>,
    pub(super) snap_guides_x: Vec<f32>,
    pub(super) snap_guides_y: Vec<f32>,
    pub(super) inline_edit: Option<InlineTextEdit>,
    pub(super) collapsed_layers: HashSet<String>,
    pub(in crate::shell) inspector_tab: InspectorTab,
    pub(super) inspect_target: InspectCodeTarget,
    pub(super) review_mode: ReviewViewMode,
    pub(super) review_proposal_id: Option<String>,
    pub(super) review_decisions: HashMap<i32, ds::DsOpDecision>,
    pub(super) slide_review_base: Option<(i64, String)>,
    pub(super) slide_review_decisions: HashMap<i64, bool>,
    pub(super) show_shapes_menu: bool,
    pub(super) show_slide_layouts: bool,
    pub(super) world_boxes: HashMap<String, (f32, f32, f32, f32)>,
    pub(super) playback: Option<super::prototype::Playback>,
    pub(super) snap: bool,
}

impl CanvasState {
    pub(super) fn primary_id(&self, doc: &Value, p: Destination, index: usize) -> Option<String> {
        if let Some(id) = self.selected_ids.first() {
            return Some(id.clone());
        }
        let i = self.selected?;
        doc[page_key(p)][index][elements(p)]
            .get(i)
            .and_then(|v| v["id"].as_str())
            .map(str::to_owned)
    }

    pub(super) fn select_single(&mut self, id: String, doc: &Value, p: Destination, index: usize) {
        self.selected = top_level_index(doc, p, index, &id);
        self.selected_ids = vec![id];
    }

    pub(super) fn toggle_selection(
        &mut self,
        id: String,
        doc: &Value,
        p: Destination,
        index: usize,
    ) {
        if let Some(pos) = self.selected_ids.iter().position(|x| x == &id) {
            self.selected_ids.remove(pos);
        } else {
            self.selected_ids.push(id);
        }
        self.selected = self
            .selected_ids
            .first()
            .and_then(|first| top_level_index(doc, p, index, first));
    }

    pub(super) fn set_selection(
        &mut self,
        ids: Vec<String>,
        doc: &Value,
        p: Destination,
        index: usize,
    ) {
        self.selected = ids
            .first()
            .and_then(|first| top_level_index(doc, p, index, first));
        self.selected_ids = ids;
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.selected_ids.clear();
    }

    pub(super) fn is_selected(&self, id: &str, top_index: Option<usize>) -> bool {
        if !self.selected_ids.is_empty() {
            self.selected_ids.iter().any(|s| s == id)
        } else {
            top_index.is_some() && self.selected == top_index
        }
    }

    pub(super) fn effective_selected_ids(
        &self,
        doc: &Value,
        p: Destination,
        index: usize,
    ) -> Vec<String> {
        if !self.selected_ids.is_empty() {
            return self.selected_ids.clone();
        }
        self.selected
            .and_then(|i| doc[page_key(p)][index][elements(p)].get(i))
            .and_then(|v| v["id"].as_str())
            .map(|s| vec![s.to_owned()])
            .unwrap_or_default()
    }
}

pub(super) fn geom(item: &Value, p: Destination) -> &Value {
    if p == Slides { &item["frame"] } else { item }
}

pub(super) fn elements(p: Destination) -> &'static str {
    if p == Slides { "elements" } else { "children" }
}

pub(super) fn num(v: &Value, k: &str) -> f32 {
    v[k].as_f64().unwrap_or_default() as f32
}

pub(super) fn top_level_index(
    doc: &Value,
    p: Destination,
    index: usize,
    id: &str,
) -> Option<usize> {
    array(&doc[page_key(p)][index], elements(p))
        .iter()
        .position(|v| v["id"].as_str() == Some(id))
}

pub(super) fn find_node_by_id<'a>(items: &'a [Value], id: &str) -> Option<&'a Value> {
    for item in items {
        if item["id"].as_str() == Some(id) {
            return Some(item);
        }
        if let Some(children) = item["children"].as_array()
            && let Some(found) = find_node_by_id(children, id)
        {
            return Some(found);
        }
        if let Some(children) = item["elements"].as_array()
            && let Some(found) = find_node_by_id(children, id)
        {
            return Some(found);
        }
    }
    None
}

pub(super) fn find_node_by_id_mut<'a>(items: &'a mut [Value], id: &str) -> Option<&'a mut Value> {
    for item in items {
        if item["id"].as_str() == Some(id) {
            return Some(item);
        }
        let child_key = if item["children"].is_array() {
            Some("children")
        } else if item["elements"].is_array() {
            Some("elements")
        } else {
            None
        };
        if let Some(key) = child_key
            && let Some(children) = item[key].as_array_mut()
            && let Some(found) = find_node_by_id_mut(children, id)
        {
            return Some(found);
        }
    }
    None
}

pub(super) fn compute_world_boxes(
    p: Destination,
    doc: &Value,
    index: usize,
) -> HashMap<String, (f32, f32, f32, f32)> {
    let mut out = HashMap::new();
    let Some(page) = array(doc, page_key(p)).get(index) else {
        return out;
    };
    if p == Designs {
        if let Ok(laid) = ds::ds_layout_page(doc.to_string(), page.to_string()) {
            for (id, b) in laid.boxes {
                out.insert(id, (b.x as f32, b.y as f32, b.w as f32, b.h as f32));
            }
            return out;
        }
        // Fallback recursive accumulation when design JSON is partially malformed.
        fn walk_design(
            items: &[Value],
            ox: f32,
            oy: f32,
            out: &mut HashMap<String, (f32, f32, f32, f32)>,
        ) {
            for item in items {
                let x = ox + num(item, "x");
                let y = oy + num(item, "y");
                let w = num(item, "w");
                let h = num(item, "h");
                if let Some(id) = item["id"].as_str() {
                    out.insert(id.to_owned(), (x, y, w, h));
                }
                if let Some(children) = item["children"].as_array() {
                    walk_design(children, x, y, out);
                }
            }
        }
        walk_design(array(page, "children"), 0., 0., &mut out);
        return out;
    }

    // Slides: use sl_flatten to resolve group children into absolute slide coordinates.
    if let Ok(deck) = sl::sl_parse_deck(doc.to_string())
        && let Some(slide) = deck.slides.get(index)
    {
        for el in &slide.elements {
            let (id, f) = sl_element_id_frame(el);
            out.insert(id, (f.x as f32, f.y as f32, f.w as f32, f.h as f32));
        }
        for el in sl::sl_flatten(slide.elements.clone()) {
            let (id, f) = sl_element_id_frame(&el);
            out.insert(id, (f.x as f32, f.y as f32, f.w as f32, f.h as f32));
        }
        return out;
    }
    for item in array(page, "elements") {
        let f = &item["frame"];
        if let Some(id) = item["id"].as_str() {
            out.insert(
                id.to_owned(),
                (num(f, "x"), num(f, "y"), num(f, "w"), num(f, "h")),
            );
        }
    }
    out
}

fn sl_element_id_frame(el: &sl::SlElement) -> (String, sl::SlFrame) {
    match el {
        sl::SlElement::Text { value } => (value.id.clone(), value.frame),
        sl::SlElement::Shape { value } => (value.id.clone(), value.frame),
        sl::SlElement::Image { value } => (value.id.clone(), value.frame),
        sl::SlElement::Line { value } => (value.id.clone(), value.frame),
        sl::SlElement::Group { value } => (value.id.clone(), value.frame),
    }
}

/// Nested hit-testing using `ds_hit_path` for Designs and `sl_flatten` order for Slides.
/// When `drill_into` is true (double-click or Cmd-click), returns the deepest child hit;
/// otherwise selects the outermost non-frame or drills one level past an already-selected parent.
pub(super) fn hit_test_canvas(
    p: Destination,
    doc: &Value,
    index: usize,
    boxes: &HashMap<String, (f32, f32, f32, f32)>,
    current_selected: &[String],
    pt: (f32, f32),
    drill_into: bool,
) -> Option<String> {
    let (x, y) = pt;
    let page = array(doc, page_key(p)).get(index)?;
    if p == Designs {
        let ds_boxes: HashMap<String, ds::DsBox> = boxes
            .iter()
            .map(|(k, &(bx, by, bw, bh))| {
                (
                    k.clone(),
                    ds::DsBox {
                        x: f64::from(bx),
                        y: f64::from(by),
                        w: f64::from(bw),
                        h: f64::from(bh),
                    },
                )
            })
            .collect();
        let path = ds::ds_hit_path(page.to_string(), ds_boxes, f64::from(x), f64::from(y), 6.0);
        if path.is_empty() {
            return None;
        }
        let items = array(page, "children");
        let unlocked: Vec<String> = path
            .into_iter()
            .filter_map(|raw| {
                serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|v| v["id"].as_str().map(str::to_owned))
            })
            .filter(|id| {
                find_node_by_id(items, id).is_some_and(|n| {
                    n["locked"] != true && n["hidden"] != true && n["visible"] != false
                })
            })
            .collect();
        if unlocked.is_empty() {
            return None;
        }
        if drill_into {
            return unlocked.last().cloned();
        }
        // If a parent along the hit path is already selected, drill one level deeper.
        if let Some(pos) = unlocked
            .iter()
            .position(|id| current_selected.iter().any(|s| s == id))
            && pos + 1 < unlocked.len()
        {
            return Some(unlocked[pos + 1].clone());
        }
        // If outermost is a top-level container frame and there's a nested leaf, prefer leaf on click
        // unless the user hit only the frame background.
        if unlocked.len() >= 2
            && find_node_by_id(items, &unlocked[0])
                .is_some_and(|n| matches!(n["type"].as_str(), Some("frame" | "section")))
        {
            return unlocked.last().cloned();
        }
        return unlocked.first().cloned();
    }

    // Slides: check top-most element first in flattened order (reverse paint order).
    let items = array(page, "elements");
    if drill_into
        && let Ok(deck) = sl::sl_parse_deck(doc.to_string())
        && let Some(slide) = deck.slides.get(index)
    {
        for el in sl::sl_flatten(slide.elements.clone()).into_iter().rev() {
            let (id, f) = sl_element_id_frame(&el);
            let is_locked = find_node_by_id(items, &id)
                .is_some_and(|n| n["locked"] == true || n["hidden"] == true);
            if is_locked {
                continue;
            }
            if x >= f.x as f32 - 4.
                && x <= (f.x + f.w) as f32 + 4.
                && y >= f.y as f32 - 4.
                && y <= (f.y + f.h) as f32 + 4.
            {
                return Some(id);
            }
        }
    }
    for item in items.iter().rev() {
        if item["locked"] == true || item["hidden"] == true {
            continue;
        }
        let Some(id) = item["id"].as_str() else {
            continue;
        };
        let (bx, by, bw, bh) = boxes.get(id).copied().unwrap_or_else(|| {
            let f = &item["frame"];
            (num(f, "x"), num(f, "y"), num(f, "w"), num(f, "h"))
        });
        if bw <= 0. && bh <= 0. {
            continue;
        }
        if x >= bx - 4. && x <= bx + bw.max(8.) + 4. && y >= by - 4. && y <= by + bh.max(8.) + 4. {
            return Some(id.to_owned());
        }
    }
    None
}

pub(super) fn marquee_select_ids(
    p: Destination,
    doc: &Value,
    index: usize,
    boxes: &HashMap<String, (f32, f32, f32, f32)>,
    rect: (f32, f32, f32, f32),
) -> Vec<String> {
    let (rx, ry, rw, rh) = rect;
    let r_right = rx + rw;
    let r_bottom = ry + rh;
    let Some(page) = array(doc, page_key(p)).get(index) else {
        return Vec::new();
    };
    let items = array(page, elements(p));
    let mut hits = Vec::new();
    for (id, &(bx, by, bw, bh)) in boxes {
        if bw <= 0. || bh <= 0. {
            continue;
        }
        let Some(node) = find_node_by_id(items, id) else {
            continue;
        };
        if node["locked"] == true || node["hidden"] == true {
            continue;
        }
        // Skip outer page-level frames when marqueeing inside them unless fully enclosed.
        if p == Designs
            && matches!(node["type"].as_str(), Some("frame" | "section"))
            && (bx < rx || by < ry || bx + bw > r_right || by + bh > r_bottom)
        {
            continue;
        }
        let intersects = bx <= r_right && bx + bw >= rx && by <= r_bottom && by + bh >= ry;
        if intersects {
            hits.push(id.clone());
        }
    }
    hits.sort();
    hits
}

pub(super) fn apply_resize_8(
    frame: (f32, f32, f32, f32),
    handle: Handle8,
    dx: f32,
    dy: f32,
    min_size: f32,
) -> (f32, f32, f32, f32) {
    let (mut x, mut y, mut w, mut h) = frame;
    let right = x + w;
    let bottom = y + h;
    match handle {
        Handle8::Nw => {
            x = (x + dx).min(right - min_size);
            y = (y + dy).min(bottom - min_size);
            w = right - x;
            h = bottom - y;
        }
        Handle8::N => {
            y = (y + dy).min(bottom - min_size);
            h = bottom - y;
        }
        Handle8::Ne => {
            w = (w + dx).max(min_size);
            y = (y + dy).min(bottom - min_size);
            h = bottom - y;
        }
        Handle8::E => {
            w = (w + dx).max(min_size);
        }
        Handle8::Se => {
            w = (w + dx).max(min_size);
            h = (h + dy).max(min_size);
        }
        Handle8::S => {
            h = (h + dy).max(min_size);
        }
        Handle8::Sw => {
            x = (x + dx).min(right - min_size);
            w = right - x;
            h = (h + dy).max(min_size);
        }
        Handle8::W => {
            x = (x + dx).min(right - min_size);
            w = right - x;
        }
    }
    (x.round(), y.round(), w.round(), h.round())
}

pub(super) fn snap_move_delta(
    doc: &DocumentView,
    moving_ids: &[String],
    base_boxes: &HashMap<String, (f32, f32, f32, f32)>,
    dx: f32,
    dy: f32,
) -> (f32, f32, Vec<f32>, Vec<f32>) {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for id in moving_ids {
        if let Some(&(bx, by, bw, bh)) = base_boxes.get(id) {
            min_x = min_x.min(bx);
            min_y = min_y.min(by);
            max_x = max_x.max(bx + bw);
            max_y = max_y.max(by + bh);
        }
    }
    if !min_x.is_finite() {
        return (dx, dy, Vec::new(), Vec::new());
    }
    let target = sl::SlBox {
        l: f64::from(min_x + dx),
        t: f64::from(min_y + dy),
        r: f64::from(max_x + dx),
        b: f64::from(max_y + dy),
    };
    let moving_set: HashSet<&str> = moving_ids.iter().map(String::as_str).collect();
    let others: Vec<sl::SlFrame> = base_boxes
        .iter()
        .filter(|(k, _)| !moving_set.contains(k.as_str()))
        .map(|(_, &(bx, by, bw, bh))| sl::SlFrame {
            x: f64::from(bx),
            y: f64::from(by),
            w: f64::from(bw),
            h: f64::from(bh),
        })
        .collect();
    let (cw, ch) = if doc.kind == Slides {
        (
            doc.json["size"]["w"].as_f64().unwrap_or(1600.),
            doc.json["size"]["h"].as_f64().unwrap_or(900.),
        )
    } else {
        let (_, _, bw, bh) = doc.canvas.bounds.unwrap_or((0., 0., 1440., 900.));
        (f64::from(bw), f64::from(bh))
    };
    let snap = sl::sl_snap_move(target, cw, ch, others, 8.0);
    let final_dx = dx + snap.dx as f32;
    let final_dy = dy + snap.dy as f32;
    let gx = snap.guides_x.into_iter().map(|v| v as f32).collect();
    let gy = snap.guides_y.into_iter().map(|v| v as f32).collect();
    (final_dx, final_dy, gx, gy)
}

pub(super) fn apply_delta_to_ids(
    p: Destination,
    doc: &mut Value,
    index: usize,
    ids: &[String],
    dx: f32,
    dy: f32,
) {
    let Some(items) = doc[page_key(p)][index][elements(p)].as_array_mut() else {
        return;
    };
    for id in ids {
        if let Some(node) = find_node_by_id_mut(items, id) {
            if node["locked"] == true {
                continue;
            }
            let frame = if p == Slides {
                &mut node["frame"]
            } else {
                node
            };
            let nx = (num(frame, "x") + dx).round();
            let ny = (num(frame, "y") + dy).round();
            frame["x"] = json!(nx);
            frame["y"] = json!(ny);
        }
    }
}

pub(super) fn apply_frame_to_id(
    p: Destination,
    doc: &mut Value,
    index: usize,
    id: &str,
    frame_rect: (f32, f32, f32, f32),
) {
    let Some(items) = doc[page_key(p)][index][elements(p)].as_array_mut() else {
        return;
    };
    if let Some(node) = find_node_by_id_mut(items, id) {
        if node["locked"] == true {
            return;
        }
        let frame = if p == Slides {
            &mut node["frame"]
        } else {
            node
        };
        frame["x"] = json!(frame_rect.0.round());
        frame["y"] = json!(frame_rect.1.round());
        frame["w"] = json!(frame_rect.2.round());
        frame["h"] = json!(frame_rect.3.round());
    }
}

pub(super) fn move_layer(doc: &mut DocumentView, i: usize, resize: bool, dx: f32, dy: f32) {
    let p = doc.kind;
    let Some(item) = doc.json[page_key(p)][doc.index][elements(p)].get_mut(i) else {
        return;
    };
    if item["locked"] == true {
        return;
    }
    let snap = doc.canvas.snap;
    let frame = if p == Slides {
        &mut item["frame"]
    } else {
        item
    };
    let (a, b, min) = if resize {
        ("w", "h", 24.)
    } else {
        ("x", "y", -2000.)
    };
    let next = |v: f32| {
        let v = if snap {
            (v / 8.).round() * 8.
        } else {
            v.round()
        };
        v.clamp(min, 8000.)
    };
    let x = next(num(frame, a) + dx);
    let y = next(num(frame, b) + dy);
    if (x - num(frame, a)).abs() < 0.5 && (y - num(frame, b)).abs() < 0.5 {
        return;
    }
    let prev_a = frame.get(a).cloned();
    let prev_b = frame.get(b).cloned();
    frame[a] = json!(x);
    frame[b] = json!(y);
    doc.canvas
        .undo
        .push(LayerEdit::Geometry(i, a, prev_a, b, prev_b));
    doc.canvas.redo.clear();
    doc.canvas.selected = Some(i);
    if let Some(id) = doc.json[page_key(p)][doc.index][elements(p)]
        .get(i)
        .and_then(|v| v["id"].as_str())
        .map(str::to_owned)
    {
        doc.canvas.selected_ids = vec![id];
    }
    doc.show(p, doc.index)
}

pub(super) fn create_element_at(
    doc: &mut DocumentView,
    tool: CanvasTool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> Option<String> {
    let p = doc.kind;
    let mut updated = doc.json.clone();
    let list = updated[page_key(p)][doc.index][elements(p)].as_array_mut()?;
    let rx = x.round();
    let ry = y.round();
    let rw = w.max(40.).round();
    let rh = h.max(24.).round();
    let (id, node) = if p == Slides {
        let id = sl::sl_new_id("e".into());
        let node = match tool {
            CanvasTool::Text => json!({
                "id": id,
                "type": "text",
                "frame": {"x": rx, "y": ry, "w": rw.max(260.), "h": rh.max(64.)},
                "paragraphs": [{"runs": [{"text": "Text"}]}]
            }),
            CanvasTool::Line => json!({
                "id": id,
                "type": "line",
                "stroke": "#7155cf",
                "strokeWidth": 4,
                "frame": {"x": rx, "y": ry, "w": rw.max(180.), "h": 1}
            }),
            CanvasTool::SlideShape(kind) => json!({
                "id": id,
                "type": "shape",
                "shape": shape_serde_name(kind),
                "fill": "#7155cf",
                "frame": {"x": rx, "y": ry, "w": rw.max(160.), "h": rh.max(100.)}
            }),
            CanvasTool::Rect => json!({
                "id": id,
                "type": "shape",
                "shape": "rect",
                "fill": "#7155cf",
                "frame": {"x": rx, "y": ry, "w": rw.max(160.), "h": rh.max(100.)}
            }),
            CanvasTool::Ellipse => json!({
                "id": id,
                "type": "shape",
                "shape": "ellipse",
                "fill": "#7155cf",
                "frame": {"x": rx, "y": ry, "w": rw.max(140.), "h": rh.max(140.)}
            }),
            _ => return None,
        };
        (id, node)
    } else {
        let id = ds::ds_new_id("n".into());
        let node = match tool {
            CanvasTool::Frame => json!({
                "id": id, "type": "frame", "name": "Frame",
                "x": rx, "y": ry, "w": rw.max(360.), "h": rh.max(280.),
                "fill": "#1c1c27", "radius": 12, "children": []
            }),
            CanvasTool::Rect => json!({
                "id": id, "type": "shape", "shape": "rect", "name": "Rectangle",
                "x": rx, "y": ry, "w": rw.max(160.), "h": rh.max(96.),
                "fill": "#7155cf", "radius": 8
            }),
            CanvasTool::Ellipse => json!({
                "id": id, "type": "shape", "shape": "ellipse", "name": "Ellipse",
                "x": rx, "y": ry, "w": rw.max(120.), "h": rh.max(120.),
                "fill": "#7155cf"
            }),
            CanvasTool::Line => json!({
                "id": id, "type": "shape", "shape": "line", "name": "Line",
                "x": rx, "y": ry, "w": rw.max(180.), "h": 2,
                "stroke": "#7155cf", "strokeWidth": 2
            }),
            CanvasTool::Pen => json!({
                "id": id, "type": "path", "name": "Vector",
                "x": rx, "y": ry, "w": rw.max(140.), "h": rh.max(90.),
                "d": "M 0 45 C 35 0, 105 90, 140 45",
                "stroke": "#7155cf", "strokeWidth": 3
            }),
            CanvasTool::Text => json!({
                "id": id, "type": "text", "name": "Text",
                "x": rx, "y": ry, "w": rw.max(220.), "h": rh.max(48.),
                "paragraphs": [{"runs": [{"text": "Heading", "size": 20, "color": "#f0eff7"}]}]
            }),
            CanvasTool::Sticky => json!({
                "id": id, "type": "sticky", "name": "Sticky note",
                "x": rx, "y": ry, "w": rw.max(180.), "h": rh.max(140.),
                "fill": "#fde68a",
                "paragraphs": [{"runs": [{"text": "Note", "size": 15, "color": "#1c1c27"}]}]
            }),
            CanvasTool::Section => json!({
                "id": id, "type": "section", "name": "Section",
                "x": rx, "y": ry, "w": rw.max(480.), "h": rh.max(360.),
                "fill": "#222230", "radius": 14, "children": []
            }),
            CanvasTool::Connector => {
                // If two nodes are selected, connect them via `ds_connect_nodes`; else draw a line shape.
                if doc.canvas.selected_ids.len() >= 2
                    && let Some(res) = ds::ds_connect_nodes(
                        doc.json.to_string(),
                        doc.canvas.selected_ids[0].clone(),
                        doc.canvas.selected_ids[1].clone(),
                    )
                    && let Ok(parsed) = serde_json::from_str::<Value>(&res.design_json)
                {
                    doc.stage_structure(parsed);
                    doc.canvas
                        .select_single(res.id.clone(), &doc.json, p, doc.index);
                    doc.canvas.tool = CanvasTool::Select;
                    return Some(res.id);
                }
                json!({
                    "id": id, "type": "shape", "shape": "line", "name": "Connector",
                    "x": rx, "y": ry, "w": rw.max(180.), "h": 2,
                    "stroke": "#4ba3ff", "strokeWidth": 2
                })
            }
            _ => return None,
        };
        (id, node)
    };
    list.push(node);
    doc.stage_structure(updated);
    doc.canvas
        .select_single(id.clone(), &doc.json, p, doc.index);
    doc.canvas.tool = CanvasTool::Select;
    Some(id)
}

impl DocumentView {
    pub(super) fn canvas_bounds(&self) -> Option<(f32, f32, f32, f32)> {
        if self.kind == Slides {
            let s = &self.json["size"];
            let w = num(s, "w");
            let h = num(s, "h");
            Some((
                0.,
                0.,
                if w > 0. { w } else { 1920. },
                if h > 0. { h } else { 1080. },
            ))
        } else if self.kind == Designs {
            let page = array(&self.json, "pages").get(self.index)?;
            let b = ds::ds_layout_page(self.json.to_string(), page.to_string())
                .ok()?
                .box_rect;
            if b.w > 0. && b.h > 0. {
                Some((b.x as f32, b.y as f32, b.w as f32, b.h as f32))
            } else {
                None
            }
        } else {
            None
        }
    }

    pub(super) fn refresh_world_boxes(&mut self) {
        self.canvas.world_boxes = compute_world_boxes(self.kind, &self.json, self.index);
    }

    pub(super) fn undo_layer(&mut self) {
        let current_snapshot = (self.json.clone(), self.source.clone());
        let (i, a, x, b, y) = match self.canvas.undo.pop() {
            Some(LayerEdit::Structure(previous)) => {
                self.canvas.redo.push(current_snapshot);
                self.json = previous;
                self.canvas.clear_selection();
                self.canvas.inline_edit = None;
                self.show(self.kind, self.index);
                return;
            }
            Some(LayerEdit::Text(previous_text)) => {
                self.canvas.redo.push(current_snapshot);
                self.source = previous_text;
                return;
            }
            Some(LayerEdit::Geometry(i, a, x, b, y)) => (i, a, x, b, y),
            None => return,
        };
        self.canvas.redo.push(current_snapshot);
        if self.canvas.undo.is_empty() {
            if let Ok(original) = serde_json::from_str(&self.source) {
                self.json = original
            }
        } else {
            let item = &mut self.json[page_key(self.kind)][self.index][elements(self.kind)][i];
            let frame = if self.kind == Slides {
                &mut item["frame"]
            } else {
                item
            };
            if let Some(frame) = frame.as_object_mut() {
                for (key, prev) in [(a, x), (b, y)] {
                    if let Some(prev) = prev {
                        frame.insert(key.into(), prev);
                    } else {
                        frame.remove(key);
                    }
                }
            }
        }
        self.canvas.selected = Some(i);
        if let Some(id) = self.json[page_key(self.kind)][self.index][elements(self.kind)]
            .get(i)
            .and_then(|v| v["id"].as_str())
            .map(str::to_owned)
        {
            self.canvas.selected_ids = vec![id];
        }
        self.show(self.kind, self.index)
    }

    pub(super) fn redo_layer(&mut self) {
        let Some((next_json, next_source)) = self.canvas.redo.pop() else {
            return;
        };
        if self.kind == Canvases {
            let prev = std::mem::replace(&mut self.source, next_source);
            self.canvas.undo.push(LayerEdit::Text(prev));
        } else {
            let prev = std::mem::replace(&mut self.json, next_json);
            self.canvas.undo.push(LayerEdit::Structure(prev));
            self.show(self.kind, self.index);
        }
    }
}

pub(super) fn node_plain_text(p: Destination, node: &Value) -> String {
    if p == Slides || node["paragraphs"].is_array() {
        let plain = ds::ds_plain_text(node["paragraphs"].to_string());
        if !plain.is_empty() {
            return plain;
        }
        if let Some(tb) = node.get("text")
            && tb["paragraphs"].is_array()
        {
            return ds::ds_plain_text(tb["paragraphs"].to_string());
        }
    }
    node["text"]
        .as_str()
        .or_else(|| node["label"].as_str())
        .unwrap_or("")
        .to_owned()
}

pub(super) fn is_text_editable_node(p: Destination, node: &Value) -> bool {
    if node["locked"] == true {
        return false;
    }
    if p == Slides {
        matches!(node["type"].as_str(), Some("text" | "shape"))
    } else {
        matches!(node["type"].as_str(), Some("text" | "sticky"))
            || node["paragraphs"].is_array()
            || node["text"].is_string()
    }
}

impl Workspace {
    pub(super) fn start_inline_text_edit(
        &mut self,
        node_id: String,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return false;
        };
        let p = doc.kind;
        let idx = doc.index;
        let Some(page) = array(&doc.json, page_key(p)).get(idx) else {
            return false;
        };
        let Some(node) = find_node_by_id(array(page, elements(p)), &node_id) else {
            return false;
        };
        if !is_text_editable_node(p, node) {
            return false;
        }
        let initial = node_plain_text(p, node);
        let frame = doc
            .canvas
            .world_boxes
            .get(&node_id)
            .copied()
            .unwrap_or_else(|| {
                let f = geom(node, p);
                (
                    num(f, "x"),
                    num(f, "y"),
                    num(f, "w").max(160.),
                    num(f, "h").max(44.),
                )
            });
        let (font_size, bold, italic, align, color) = if p == Slides {
            let para0 = &node["paragraphs"][0];
            let run0 = &para0["runs"][0];
            (
                run0["size"].as_f64().unwrap_or(24.) as f32,
                run0["bold"] == true,
                run0["italic"] == true,
                para0["align"].as_str().unwrap_or("left").to_owned(),
                run0["color"].as_str().unwrap_or("#f0eff7").to_owned(),
            )
        } else {
            (
                node["fontSize"].as_f64().unwrap_or(16.) as f32,
                node["fontWeight"].as_i64().unwrap_or(400) >= 600,
                node["italic"] == true,
                node["align"].as_str().unwrap_or("left").to_owned(),
                node["color"].as_str().unwrap_or("#f0eff7").to_owned(),
            )
        };
        let editor = cx.new(|cx| TextareaState::new(w, cx).rows(3).default_value(initial));
        editor.update(cx, |s, cx| s.focus(w, cx));
        doc.canvas.inline_edit = Some(InlineTextEdit {
            node_id,
            editor,
            frame,
            font_size,
            bold,
            italic,
            align,
            color,
        });
        cx.notify();
        true
    }

    pub(super) fn commit_inline_text_edit(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let Some(edit) = doc.canvas.inline_edit.take() else {
            return;
        };
        let text = edit.editor.read(cx).value().to_string();
        let p = doc.kind;
        let idx = doc.index;
        let mut updated = doc.json.clone();
        let Some(items) = updated[page_key(p)][idx][elements(p)].as_array_mut() else {
            return;
        };
        if let Some(node) = find_node_by_id_mut(items, &edit.node_id) {
            if p == Slides {
                let target_paras = if node["type"] == "shape" {
                    if !node["text"]["paragraphs"].is_array() {
                        node["text"] = json!({"paragraphs": [{"align": edit.align, "runs": [{"text": text, "size": edit.font_size, "bold": edit.bold, "italic": edit.italic, "color": edit.color}]}]});
                        None
                    } else {
                        Some(&mut node["text"]["paragraphs"])
                    }
                } else {
                    if !node["paragraphs"].is_array() {
                        node["paragraphs"] =
                            json!([{"align": edit.align, "runs": [{"text": text}]}]);
                    }
                    Some(&mut node["paragraphs"])
                };
                if let Some(paras) = target_paras {
                    if edit_paragraphs(paras, &text).is_err() {
                        let lines: Vec<Value> = text
                            .split('\n')
                            .map(|line| {
                                json!({
                                    "align": edit.align,
                                    "runs": [{
                                        "text": line,
                                        "size": edit.font_size,
                                        "bold": edit.bold,
                                        "italic": edit.italic,
                                        "color": edit.color
                                    }]
                                })
                            })
                            .collect();
                        *paras = json!(lines);
                    } else if let Some(arr) = paras.as_array_mut() {
                        for para in arr {
                            para["align"] = json!(edit.align);
                            if let Some(runs) = para["runs"].as_array_mut() {
                                for run in runs {
                                    run["size"] = json!(edit.font_size);
                                    run["bold"] = json!(edit.bold);
                                    run["italic"] = json!(edit.italic);
                                    if !edit.color.is_empty() {
                                        run["color"] = json!(edit.color);
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                node["text"] = json!(text);
                node["fontSize"] = json!(edit.font_size);
                node["fontWeight"] = json!(if edit.bold { 700 } else { 400 });
                node["italic"] = json!(edit.italic);
                node["align"] = json!(edit.align);
                if !edit.color.is_empty() {
                    node["color"] = json!(edit.color);
                }
            }
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn cancel_inline_text_edit(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(doc) = self.hub.tools.pages.document.as_mut() {
            doc.canvas.inline_edit = None;
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn delete_selected_layers(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let ids = doc.canvas.effective_selected_ids(&doc.json, p, idx);
        if ids.is_empty() {
            return;
        }
        let id_set: HashSet<String> = ids.into_iter().collect();
        let mut updated = doc.json.clone();
        fn remove_ids(list: &mut Vec<Value>, ids: &HashSet<String>) -> bool {
            let before = list.len();
            list.retain(|item| {
                let locked = item["locked"] == true;
                let hit = item["id"].as_str().is_some_and(|s| ids.contains(s));
                locked || !hit
            });
            let mut changed = list.len() != before;
            for item in list.iter_mut() {
                if let Some(children) = item["children"].as_array_mut() {
                    changed |= remove_ids(children, ids);
                }
                if let Some(children) = item["elements"].as_array_mut() {
                    changed |= remove_ids(children, ids);
                }
            }
            changed
        }
        if let Some(arr) = updated[page_key(p)][idx][elements(p)].as_array_mut()
            && remove_ids(arr, &id_set)
        {
            doc.canvas.clear_selection();
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    pub(super) fn duplicate_selected_layers(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let ids = doc.canvas.effective_selected_ids(&doc.json, p, idx);
        if ids.is_empty() {
            return;
        }
        if p == Designs {
            if let Ok(res) = ds::ds_duplicate_nodes(doc.json.to_string(), ids, 20.0)
                && let Ok(parsed) = serde_json::from_str::<Value>(&res.design_json)
            {
                doc.stage_structure(parsed);
                doc.canvas.set_selection(res.ids, &doc.json, p, idx);
                self.schedule_document_autosave(w, cx);
                cx.notify();
            }
        } else {
            let mut updated = doc.json.clone();
            let id_set: HashSet<String> = ids.into_iter().collect();
            let mut new_ids = Vec::new();
            if let Some(arr) = updated["slides"][idx]["elements"].as_array_mut() {
                let clones: Vec<Value> = arr
                    .iter()
                    .filter(|el| el["id"].as_str().is_some_and(|s| id_set.contains(s)))
                    .cloned()
                    .map(|mut el| {
                        let nid = sl::sl_new_id("e".into());
                        new_ids.push(nid.clone());
                        el["id"] = json!(nid);
                        if let Some(f) = el["frame"].as_object_mut() {
                            let x = f.get("x").and_then(Value::as_f64).unwrap_or(0.) + 20.;
                            let y = f.get("y").and_then(Value::as_f64).unwrap_or(0.) + 20.;
                            f.insert("x".into(), json!(x));
                            f.insert("y".into(), json!(y));
                        }
                        el
                    })
                    .collect();
                arr.extend(clones);
            }
            if !new_ids.is_empty() {
                doc.stage_structure(updated);
                doc.canvas.set_selection(new_ids, &doc.json, p, idx);
                self.schedule_document_autosave(w, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn group_selected_layers(&mut self, ungroup: bool, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let ids = doc.canvas.effective_selected_ids(&doc.json, p, idx);
        if ids.is_empty() {
            return;
        }
        if p == Designs {
            if ungroup {
                if let Ok(res) = ds::ds_ungroup_nodes(doc.json.to_string(), ids)
                    && let Ok(parsed) = serde_json::from_str::<Value>(&res.design_json)
                {
                    doc.stage_structure(parsed);
                    doc.canvas.set_selection(res.ids, &doc.json, p, idx);
                    self.schedule_document_autosave(w, cx);
                    cx.notify();
                }
            } else if ids.len() >= 2
                && let Some(res) = ds::ds_group_nodes(doc.json.to_string(), ids)
                && let Ok(parsed) = serde_json::from_str::<Value>(&res.design_json)
            {
                doc.stage_structure(parsed);
                doc.canvas.select_single(res.id, &doc.json, p, idx);
                self.schedule_document_autosave(w, cx);
                cx.notify();
            }
        } else if let Ok(mut deck) = sl::sl_parse_deck(doc.json.to_string())
            && let Some(slide) = deck.slides.get_mut(idx)
        {
            let new_ids = if ungroup {
                let res = sl::sl_ungroup_elements(slide.elements.clone(), ids);
                slide.elements = res.elements;
                res.ids
            } else if let Some(res) = sl::sl_group_elements(slide.elements.clone(), ids) {
                slide.elements = res.elements;
                vec![res.group_id]
            } else {
                return;
            };
            if let Ok(encoded) = sl::sl_encode_deck(deck)
                && let Ok(parsed) = serde_json::from_str::<Value>(&encoded)
            {
                doc.stage_structure(parsed);
                doc.canvas.set_selection(new_ids, &doc.json, p, idx);
                self.schedule_document_autosave(w, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn align_or_distribute_selected(
        &mut self,
        align: Option<sl::SlAlignOp>,
        distribute_horizontal: Option<bool>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let ids = doc.canvas.effective_selected_ids(&doc.json, p, idx);
        if ids.is_empty() {
            return;
        }
        let mut frames = HashMap::new();
        for id in &ids {
            if let Some(&(x, y, fw, fh)) = doc.canvas.world_boxes.get(id) {
                frames.insert(
                    id.clone(),
                    sl::SlFrame {
                        x: f64::from(x),
                        y: f64::from(y),
                        w: f64::from(fw),
                        h: f64::from(fh),
                    },
                );
            }
        }
        if frames.is_empty() {
            return;
        }
        let updated_frames = if let Some(op) = align {
            let target = if frames.len() >= 2 {
                sl::sl_union_box(frames.values().cloned().collect())
            } else {
                let (bx, by, bw, bh) = doc.canvas.bounds.unwrap_or((0., 0., 1600., 900.));
                Some(sl::SlBox {
                    l: f64::from(bx),
                    t: f64::from(by),
                    r: f64::from(bx + bw),
                    b: f64::from(by + bh),
                })
            };
            let Some(target) = target else {
                return;
            };
            sl::sl_align_frames(frames.clone(), op, target)
        } else if let Some(horiz) = distribute_horizontal {
            if frames.len() < 3 {
                return;
            }
            sl::sl_distribute_frames(frames.clone(), horiz)
        } else {
            return;
        };
        let mut next = doc.json.clone();
        for (id, next_frame) in updated_frames {
            if let Some(orig) = frames.get(&id) {
                let dx = (next_frame.x - orig.x) as f32;
                let dy = (next_frame.y - orig.y) as f32;
                apply_delta_to_ids(p, &mut next, idx, &[id], dx, dy);
            }
        }
        doc.stage_structure(next);
        self.schedule_document_autosave(w, cx);
        cx.notify();
    }

    pub(super) fn reorder_selected_layers(
        &mut self,
        op: sl::SlZOrder,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let ids = doc.canvas.effective_selected_ids(&doc.json, p, idx);
        if ids.is_empty() {
            return;
        }
        if p == Designs {
            let op_str = match op {
                sl::SlZOrder::Front => "front",
                sl::SlZOrder::Back => "back",
                sl::SlZOrder::Forward => "forward",
                sl::SlZOrder::Backward => "backward",
            };
            if let Ok(updated) = ds::ds_reorder_nodes(doc.json.to_string(), ids, op_str.into())
                && let Ok(parsed) = serde_json::from_str::<Value>(&updated)
            {
                doc.stage_structure(parsed);
                self.schedule_document_autosave(w, cx);
                cx.notify();
            }
        } else if let Ok(mut deck) = sl::sl_parse_deck(doc.json.to_string())
            && let Some(slide) = deck.slides.get_mut(idx)
        {
            slide.elements = sl::sl_reorder(slide.elements.clone(), ids, op);
            if let Ok(encoded) = sl::sl_encode_deck(deck)
                && let Ok(parsed) = serde_json::from_str::<Value>(&encoded)
            {
                doc.stage_structure(parsed);
                self.schedule_document_autosave(w, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn zoom_to_selection(&mut self, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let ids = doc
            .canvas
            .effective_selected_ids(&doc.json, doc.kind, doc.index);
        let Some((left, top, bw, bh)) = doc.canvas.bounds else {
            return;
        };
        if ids.is_empty() {
            doc.canvas.zoom = Some(1.0);
            doc.canvas.pan = (0., 0.);
            cx.notify();
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for id in &ids {
            if let Some(&(bx, by, w, h)) = doc.canvas.world_boxes.get(id) {
                min_x = min_x.min(bx);
                min_y = min_y.min(by);
                max_x = max_x.max(bx + w);
                max_y = max_y.max(by + h);
            }
        }
        if !min_x.is_finite() {
            return;
        }
        let sw = (max_x - min_x).max(80.);
        let sh = (max_y - min_y).max(60.);
        let z = ((bw / sw).min(bh / sh) * 0.65).clamp(0.4, 3.0);
        doc.canvas.zoom = Some(z);
        let cx_sel = (min_x + max_x) * 0.5 - left;
        let cy_sel = (min_y + max_y) * 0.5 - top;
        let cx_doc = bw * 0.5;
        let cy_doc = bh * 0.5;
        doc.canvas.pan = ((cx_doc - cx_sel) * 0.4, (cy_doc - cy_sel) * 0.4);
        cx.notify();
    }

    pub(super) fn manipulate_canvas(&self, doc: &DocumentView, width: f32, h: f32, cx: &Cx) -> Div {
        let p = doc.kind;
        let Some((left, top, w0, h0)) = doc.canvas.bounds else {
            return div()
                .flex_1()
                .items_center()
                .justify_center()
                .child(muted("Empty page. Use the toolbar to add layers."));
        };
        if w0 <= 0. || h0 <= 0. {
            return muted("Preview unavailable");
        }
        let stage_w = width.max(200.);
        let stage_h = h.max(200.);
        let pad = 32.0_f32;
        let fit_scale =
            ((stage_w - pad * 2.).max(80.) / w0).min((stage_h - pad * 2.).max(80.) / h0);
        let zoom = doc.canvas.zoom.unwrap_or(1.0).clamp(0.15, 4.0);
        let scale = (fit_scale * zoom).max(0.05);
        let art_w = (w0 * scale).round().max(1.);
        let art_h = (h0 * scale).round().max(1.);
        let base_left = ((stage_w - art_w) * 0.5).round() + doc.canvas.pan.0;
        let base_top = ((stage_h - art_h) * 0.5).round() + doc.canvas.pan.1;

        let origin = Rc::new(Cell::new(Point::default()));
        let mark = origin.clone();

        let active_image = self.review_preview_image(doc).or_else(|| doc.image.clone());
        let mut artboard = div()
            .id("studio-artboard")
            .debug_selector(|| "studio-artboard".into())
            .absolute()
            .left(px(base_left))
            .top(px(base_top))
            .w(px(art_w))
            .h(px(art_h))
            .when(p == Slides, |v| {
                v.rounded(px(6.))
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .shadow_lg()
            })
            .child(
                canvas(move |b, _, _| mark.set(b.origin), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .when_some(active_image, |v, image_src| {
                v.child(
                    div()
                        .size_full()
                        .when(p == Slides, |d| d.rounded(px(5.)))
                        .overflow_hidden()
                        .child(
                            img(image_src)
                                .w(px(art_w))
                                .h(px(art_h))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
            });

        // Render selection outlines & 8-handle resize grips for active selection.
        let selected_ids = doc.canvas.effective_selected_ids(&doc.json, p, doc.index);
        for sel_id in &selected_ids {
            if let Some(&(bx, by, bw, bh)) = doc.canvas.world_boxes.get(sel_id) {
                let sx = (bx - left) * scale;
                let sy = (by - top) * scale;
                let sw = (bw * scale).max(6.);
                let sh = (bh * scale).max(6.);
                let is_primary = selected_ids.len() == 1 || selected_ids.first() == Some(sel_id);
                let mut sel_box = div()
                    .debug_selector({
                        let id = sel_id.clone();
                        move || format!("studio-selection-{id}")
                    })
                    .absolute()
                    .left(px(sx))
                    .top(px(sy))
                    .w(px(sw))
                    .h(px(sh))
                    .border_2()
                    .border_color(rgb(BLUE));

                if is_primary && selected_ids.len() == 1 && doc.canvas.inline_edit.is_none() {
                    let handle_sz = 9.0_f32;
                    let half = handle_sz * 0.5;
                    for handle in Handle8::ALL {
                        let (hx, hy) = match handle {
                            Handle8::Nw => (-half, -half),
                            Handle8::N => (sw * 0.5 - half, -half),
                            Handle8::Ne => (sw - half, -half),
                            Handle8::E => (sw - half, sh * 0.5 - half),
                            Handle8::Se => (sw - half, sh - half),
                            Handle8::S => (sw * 0.5 - half, sh - half),
                            Handle8::Sw => (-half, sh - half),
                            Handle8::W => (-half, sh * 0.5 - half),
                        };
                        let node_id = sel_id.clone();
                        let origin_h = origin.clone();
                        sel_box = sel_box.child(
                            div()
                                .id(handle.id())
                                .debug_selector(move || handle.id().into())
                                .absolute()
                                .left(px(hx))
                                .top(px(hy))
                                .size(px(handle_sz))
                                .rounded(px(2.))
                                .bg(rgb(0xffffff))
                                .border_1()
                                .border_color(rgb(BLUE))
                                .cursor(handle.cursor())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let Some(d) = s.hub.tools.pages.document.as_mut() else {
                                            return;
                                        };
                                        let Some(start_frame) =
                                            d.canvas.world_boxes.get(&node_id).copied()
                                        else {
                                            return;
                                        };
                                        let o = origin_h.get();
                                        let cx_pt = (f32::from(ev.position.x - o.x)) / scale + left;
                                        let cy_pt = (f32::from(ev.position.y - o.y)) / scale + top;
                                        d.canvas.active_drag = Some(ActiveCanvasDrag::Resize {
                                            node_id: node_id.clone(),
                                            handle,
                                            start_canvas: (cx_pt, cy_pt),
                                            snapshot: d.json.clone(),
                                            start_frame,
                                            moved: false,
                                        });
                                        cx.notify();
                                    }),
                                ),
                        );
                    }
                }
                artboard = artboard.child(sel_box);
            }
        }

        // Paint live smart alignment snap guide lines.
        for &gx in &doc.canvas.snap_guides_x {
            artboard = artboard.child(
                div()
                    .absolute()
                    .left(px((gx - left) * scale))
                    .top_0()
                    .w(px(1.))
                    .h(px(art_h))
                    .bg(rgb(0xff2e97)),
            );
        }
        for &gy in &doc.canvas.snap_guides_y {
            artboard = artboard.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px((gy - top) * scale))
                    .w(px(art_w))
                    .h(px(1.))
                    .bg(rgb(0xff2e97)),
            );
        }

        // Paint live marquee or creation preview rectangle.
        let preview_rect = doc
            .canvas
            .marquee
            .or_else(|| match &doc.canvas.active_drag {
                Some(ActiveCanvasDrag::Create {
                    start_canvas,
                    current_canvas,
                    ..
                }) => Some((
                    start_canvas.0.min(current_canvas.0),
                    start_canvas.1.min(current_canvas.1),
                    (current_canvas.0 - start_canvas.0).abs(),
                    (current_canvas.1 - start_canvas.1).abs(),
                )),
                _ => None,
            });
        if let Some((mx, my, mw, mh)) = preview_rect
            && (mw > 2. || mh > 2.)
        {
            artboard = artboard.child(
                div()
                    .debug_selector(|| "studio-marquee".into())
                    .absolute()
                    .left(px((mx - left) * scale))
                    .top(px((my - top) * scale))
                    .w(px(mw * scale))
                    .h(px(mh * scale))
                    .bg(rgb(BLUE).opacity(0.14))
                    .border_1()
                    .border_color(rgb(BLUE)),
            );
        }

        // Paint numbered Review diff badges when Review inspector is active in Overlay mode.
        if doc.canvas.inspector_tab == InspectorTab::Review
            && doc.canvas.review_mode == ReviewViewMode::Overlay
        {
            for (badge_num, bx, by, kind_color) in self.review_canvas_badges(doc) {
                artboard = artboard.child(
                    div()
                        .debug_selector(move || format!("review-badge-{badge_num}"))
                        .absolute()
                        .left(px(((bx - left) * scale - 10.).max(2.)))
                        .top(px(((by - top) * scale - 10.).max(2.)))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded_full()
                        .bg(rgb(kind_color))
                        .text_color(rgb(0xffffff))
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .child(badge_num.to_string()),
                );
            }
        }

        // Paint inline on-canvas text editor overlay + floating rich formatting strip.
        if let Some(edit) = &doc.canvas.inline_edit {
            let ex = (edit.frame.0 - left) * scale;
            let ey = (edit.frame.1 - top) * scale;
            let ew = (edit.frame.2 * scale).max(210.);
            let eh = (edit.frame.3 * scale).max(68.);
            let bold = edit.bold;
            let italic = edit.italic;
            let size_pt = edit.font_size;
            let align = edit.align.clone();
            let fmt_bar = div()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER))
                .shadow_md()
                .child(link("inl-sz-dn", "A−", cx, |s, _, cx| {
                    if let Some(e) = s
                        .hub
                        .tools
                        .pages
                        .document
                        .as_mut()
                        .and_then(|d| d.canvas.inline_edit.as_mut())
                    {
                        e.font_size = (e.font_size - 2.).max(10.);
                        cx.notify();
                    }
                }))
                .child(muted(format!("{}pt", size_pt.round() as i32)))
                .child(link("inl-sz-up", "A+", cx, |s, _, cx| {
                    if let Some(e) = s
                        .hub
                        .tools
                        .pages
                        .document
                        .as_mut()
                        .and_then(|d| d.canvas.inline_edit.as_mut())
                    {
                        e.font_size = (e.font_size + 2.).min(144.);
                        cx.notify();
                    }
                }))
                .child(
                    link("inl-bold", "B", cx, |s, _, cx| {
                        if let Some(e) = s
                            .hub
                            .tools
                            .pages
                            .document
                            .as_mut()
                            .and_then(|d| d.canvas.inline_edit.as_mut())
                        {
                            e.bold ^= true;
                            cx.notify();
                        }
                    })
                    .when(bold, |b| b.primary()),
                )
                .child(
                    link("inl-italic", "I", cx, |s, _, cx| {
                        if let Some(e) = s
                            .hub
                            .tools
                            .pages
                            .document
                            .as_mut()
                            .and_then(|d| d.canvas.inline_edit.as_mut())
                        {
                            e.italic ^= true;
                            cx.notify();
                        }
                    })
                    .when(italic, |b| b.primary()),
                )
                .child(link(
                    "inl-align",
                    match align.as_str() {
                        "center" => "Center",
                        "right" => "Right",
                        _ => "Left",
                    },
                    cx,
                    |s, _, cx| {
                        if let Some(e) = s
                            .hub
                            .tools
                            .pages
                            .document
                            .as_mut()
                            .and_then(|d| d.canvas.inline_edit.as_mut())
                        {
                            e.align = match e.align.as_str() {
                                "left" => "center".into(),
                                "center" => "right".into(),
                                _ => "left".into(),
                            };
                            cx.notify();
                        }
                    },
                ))
                .child(
                    link("inl-done", "Done", cx, |s, w, cx| {
                        s.commit_inline_text_edit(w, cx)
                    })
                    .primary(),
                )
                .child(link("inl-cancel", "Esc", cx, |s, w, cx| {
                    s.cancel_inline_text_edit(w, cx)
                }));

            artboard = artboard.child(
                div()
                    .id("studio-inline-text")
                    .debug_selector(|| "studio-inline-text".into())
                    .absolute()
                    .left(px(ex.max(4.)))
                    .top(px((ey - 36.).max(4.)))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(fmt_bar)
                    .child(
                        div()
                            .w(px(ew))
                            .min_h(px(eh))
                            .rounded(px(6.))
                            .bg(rgb(BG))
                            .border_2()
                            .border_color(rgb(BLUE))
                            .p_1()
                            .child(Textarea::new(&edit.editor).h(px(eh))),
                    ),
            );
        }

        let origin_down = origin.clone();
        let origin_move = origin.clone();
        let origin_up = origin.clone();
        let tool_cursor = match doc.canvas.tool {
            CanvasTool::Hand => CursorStyle::OpenHand,
            CanvasTool::Select => CursorStyle::Arrow,
            _ => CursorStyle::Crosshair,
        };

        let pan_x = doc.canvas.pan.0;
        let pan_y = doc.canvas.pan.1;
        let dot_step = (24.0_f32 * zoom).clamp(12., 48.);
        let dot_color = rgb(MUTED).opacity(0.28);
        let grid_backdrop = (p == Designs).then(|| {
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let ox0 = f32::from(bounds.origin.x);
                    let oy0 = f32::from(bounds.origin.y);
                    let bw = f32::from(bounds.size.width);
                    let bh = f32::from(bounds.size.height);
                    let start_x = ((pan_x % dot_step) + dot_step) % dot_step;
                    let start_y = ((pan_y % dot_step) + dot_step) % dot_step;
                    let mut y = start_y;
                    while y < bh {
                        let mut x = start_x;
                        while x < bw {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(ox0 + x), px(oy0 + y)),
                                    size(px(1.5), px(1.5)),
                                ),
                                dot_color,
                            ));
                            x += dot_step;
                        }
                        y += dot_step;
                    }
                },
            )
            .absolute()
            .size_full()
        });

        let stage = div()
            .id("layer-stage")
            .debug_selector(|| "layer-stage".into())
            .relative()
            .flex_1()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .bg(rgb(hig::SUNKEN))
            .cursor(tool_cursor)
            .children(grid_backdrop)
            .child(artboard)
            .on_scroll(cx.listener(move |s, ev: &ScrollEvent, _, cx| {
                let Some(d) = s.hub.tools.pages.document.as_mut() else {
                    return;
                };
                let delta = ev.delta.pixel_delta(px(24.));
                let dx = f32::from(delta.x);
                let dy = f32::from(delta.y);
                if ev.modifiers.secondary(cx) || ev.modifiers.control {
                    let cur = d.canvas.zoom.unwrap_or(1.0);
                    let factor = (1.0 - dy * 0.004).clamp(0.75, 1.35);
                    d.canvas.zoom = Some((cur * factor).clamp(0.15, 4.0));
                } else {
                    d.canvas.pan.0 += dx;
                    d.canvas.pan.1 += dy;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseDownEvent, w, cx| {
                    if s.hub.busy {
                        return;
                    }
                    let o = origin_down.get();
                    let cx_pt = (f32::from(ev.position.x - o.x)) / scale + left;
                    let cy_pt = (f32::from(ev.position.y - o.y)) / scale + top;
                    let active_tool = s
                        .hub
                        .tools
                        .pages
                        .document
                        .as_ref()
                        .map(|d| d.canvas.tool)
                        .unwrap_or(CanvasTool::Select);
                    if s.hub
                        .tools
                        .pages
                        .document
                        .as_ref()
                        .is_some_and(|d| d.canvas.inline_edit.is_some())
                    {
                        s.commit_inline_text_edit(w, cx);
                    }
                    if active_tool == CanvasTool::Hand {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.active_drag = Some(ActiveCanvasDrag::Pan {
                                start_screen: (f32::from(ev.position.x), f32::from(ev.position.y)),
                                start_pan: d.canvas.pan,
                            });
                        }
                        cx.notify();
                        return;
                    }
                    if active_tool != CanvasTool::Select {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.active_drag = Some(ActiveCanvasDrag::Create {
                                tool: active_tool,
                                start_canvas: (cx_pt, cy_pt),
                                current_canvas: (cx_pt, cy_pt),
                            });
                        }
                        cx.notify();
                        return;
                    }
                    let hit = s.hub.tools.pages.document.as_ref().and_then(|d| {
                        hit_test_canvas(
                            d.kind,
                            &d.json,
                            d.index,
                            &d.canvas.world_boxes,
                            &d.canvas.selected_ids,
                            (cx_pt, cy_pt),
                            ev.click_count >= 2 || ev.modifiers.secondary(cx),
                        )
                    });
                    if let Some(hit_id) = hit {
                        if ev.click_count >= 2 && s.start_inline_text_edit(hit_id.clone(), w, cx) {
                            return;
                        }
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            if ev.modifiers.shift {
                                d.canvas.toggle_selection(hit_id, &d.json, d.kind, d.index);
                            } else if !d.canvas.selected_ids.iter().any(|x| x == &hit_id) {
                                d.canvas.select_single(hit_id, &d.json, d.kind, d.index);
                            }
                            d.canvas.active_drag = Some(ActiveCanvasDrag::Move {
                                start_canvas: (cx_pt, cy_pt),
                                snapshot: d.json.clone(),
                                initial_boxes: d.canvas.world_boxes.clone(),
                                moved: false,
                            });
                        }
                    } else if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        if !ev.modifiers.shift {
                            d.canvas.clear_selection();
                        }
                        d.canvas.active_drag = Some(ActiveCanvasDrag::Marquee {
                            start_canvas: (cx_pt, cy_pt),
                            current_canvas: (cx_pt, cy_pt),
                        });
                        d.canvas.marquee = Some((cx_pt, cy_pt, 0., 0.));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |s, ev: &MouseMoveEvent, _, cx| {
                let Some(d) = s.hub.tools.pages.document.as_mut() else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let Some(drag) = d.canvas.active_drag.clone() else {
                    return;
                };
                let o = origin_move.get();
                let cx_pt = (f32::from(ev.position.x - o.x)) / scale + left;
                let cy_pt = (f32::from(ev.position.y - o.y)) / scale + top;
                match drag {
                    ActiveCanvasDrag::Pan {
                        start_screen,
                        start_pan,
                    } => {
                        d.canvas.pan = (
                            start_pan.0 + f32::from(ev.position.x) - start_screen.0,
                            start_pan.1 + f32::from(ev.position.y) - start_screen.1,
                        );
                    }
                    ActiveCanvasDrag::Move {
                        start_canvas,
                        snapshot,
                        initial_boxes,
                        ..
                    } => {
                        let raw_dx = cx_pt - start_canvas.0;
                        let raw_dy = cy_pt - start_canvas.1;
                        if raw_dx.abs() < 1.5 && raw_dy.abs() < 1.5 {
                            return;
                        }
                        let ids = d.canvas.effective_selected_ids(&snapshot, d.kind, d.index);
                        let (dx, dy, gx, gy) = if d.canvas.snap {
                            snap_move_delta(d, &ids, &initial_boxes, raw_dx, raw_dy)
                        } else {
                            (raw_dx, raw_dy, Vec::new(), Vec::new())
                        };
                        let mut preview_doc = snapshot.clone();
                        apply_delta_to_ids(d.kind, &mut preview_doc, d.index, &ids, dx, dy);
                        d.json = preview_doc;
                        d.canvas.snap_guides_x = gx;
                        d.canvas.snap_guides_y = gy;
                        d.show(d.kind, d.index);
                        d.canvas.active_drag = Some(ActiveCanvasDrag::Move {
                            start_canvas,
                            snapshot,
                            initial_boxes,
                            moved: true,
                        });
                    }
                    ActiveCanvasDrag::Resize {
                        node_id,
                        handle,
                        start_canvas,
                        snapshot,
                        start_frame,
                        ..
                    } => {
                        let dx = cx_pt - start_canvas.0;
                        let dy = cy_pt - start_canvas.1;
                        let next_frame = apply_resize_8(start_frame, handle, dx, dy, 24.);
                        let mut preview_doc = snapshot.clone();
                        apply_frame_to_id(d.kind, &mut preview_doc, d.index, &node_id, next_frame);
                        d.json = preview_doc;
                        d.show(d.kind, d.index);
                        d.canvas.active_drag = Some(ActiveCanvasDrag::Resize {
                            node_id,
                            handle,
                            start_canvas,
                            snapshot,
                            start_frame,
                            moved: true,
                        });
                    }
                    ActiveCanvasDrag::Marquee { start_canvas, .. } => {
                        let rx = start_canvas.0.min(cx_pt);
                        let ry = start_canvas.1.min(cy_pt);
                        let rw = (cx_pt - start_canvas.0).abs();
                        let rh = (cy_pt - start_canvas.1).abs();
                        d.canvas.marquee = Some((rx, ry, rw, rh));
                        d.canvas.active_drag = Some(ActiveCanvasDrag::Marquee {
                            start_canvas,
                            current_canvas: (cx_pt, cy_pt),
                        });
                    }
                    ActiveCanvasDrag::Create {
                        tool, start_canvas, ..
                    } => {
                        d.canvas.active_drag = Some(ActiveCanvasDrag::Create {
                            tool,
                            start_canvas,
                            current_canvas: (cx_pt, cy_pt),
                        });
                    }
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseUpEvent, w, cx| {
                    let Some(d) = s.hub.tools.pages.document.as_mut() else {
                        return;
                    };
                    let Some(drag) = d.canvas.active_drag.take() else {
                        return;
                    };
                    d.canvas.snap_guides_x.clear();
                    d.canvas.snap_guides_y.clear();
                    d.canvas.marquee = None;
                    let mut should_autosave = false;
                    match drag {
                        ActiveCanvasDrag::Pan { .. } => {}
                        ActiveCanvasDrag::Move {
                            snapshot, moved, ..
                        }
                        | ActiveCanvasDrag::Resize {
                            snapshot, moved, ..
                        } => {
                            if moved {
                                d.canvas.undo.push(LayerEdit::Structure(snapshot));
                                d.canvas.redo.clear();
                                should_autosave = true;
                            }
                        }
                        ActiveCanvasDrag::Marquee {
                            start_canvas,
                            current_canvas,
                        } => {
                            let rx = start_canvas.0.min(current_canvas.0);
                            let ry = start_canvas.1.min(current_canvas.1);
                            let rw = (current_canvas.0 - start_canvas.0).abs();
                            let rh = (current_canvas.1 - start_canvas.1).abs();
                            if rw > 4. || rh > 4. {
                                let ids = marquee_select_ids(
                                    d.kind,
                                    &d.json,
                                    d.index,
                                    &d.canvas.world_boxes,
                                    (rx, ry, rw, rh),
                                );
                                d.canvas.set_selection(ids, &d.json, d.kind, d.index);
                            }
                        }
                        ActiveCanvasDrag::Create {
                            tool, start_canvas, ..
                        } => {
                            let o = origin_up.get();
                            let cx_pt = (f32::from(ev.position.x - o.x)) / scale + left;
                            let cy_pt = (f32::from(ev.position.y - o.y)) / scale + top;
                            let x = start_canvas.0.min(cx_pt);
                            let y = start_canvas.1.min(cy_pt);
                            let cw = (cx_pt - start_canvas.0).abs();
                            let ch = (cy_pt - start_canvas.1).abs();
                            if create_element_at(d, tool, x, y, cw, ch).is_some() {
                                should_autosave = true;
                            }
                        }
                    }
                    if should_autosave {
                        s.schedule_document_autosave(w, cx);
                    }
                    cx.notify();
                }),
            );
        div().flex().flex_1().min_w_0().min_h_0().child(stage)
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[core::prelude::v1::test]
fn slide_and_design_geometry_round_trip_without_touching_other_fields() {
    for kind in [Slides, Designs] {
        let original = sample(kind);
        let mut doc = DocumentView {
            kind,
            id: "sample".into(),
            seq: 3,
            source: original.to_string(),
            json: original.clone(),
            index: 0,
            images: Artwork::new(),
            image: None,
            thumbs: Vec::new(),
            presenting: false,
            presenter_notes: false,
            presenter_hud: true,
            presenter_started: None,
            jump: String::new(),
            shortcuts: false,
            canvas: CanvasState::default(),
        };
        let mut locked = original.clone();
        locked[page_key(kind)][0][elements(kind)][0]["locked"] = json!(true);
        doc.stage_structure(locked.clone());
        move_layer(&mut doc, 0, false, 10., -5.);
        move_layer(&mut doc, 0, true, 20., 12.);
        assert_eq!(doc.json, locked);
        assert_eq!(doc.canvas.undo.len(), 1);
        doc.undo_layer();
        assert_eq!(doc.json, original);
        move_layer(&mut doc, 0, false, 10., -5.);
        let moved = doc.json.clone();
        assert_ne!(moved, original);
        move_layer(&mut doc, 0, true, 20., 12.);
        assert_ne!(moved, doc.json);
        doc.undo_layer();
        assert_eq!(doc.json, moved);
        doc.undo_layer();
        assert_eq!(doc.json, original);
        assert!(doc.canvas.undo.is_empty());
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[core::prelude::v1::test]
fn nested_hit_testing_marquee_eight_handle_resize_and_snap_guides_work() {
    // 1. Nested Design hit-testing via ds_layout_page + ds_hit_path.
    let nested_design = json!({
        "schema": 1,
        "mode": "dark",
        "assets": {},
        "links": [],
        "token_sets": {},
        "pages": [{
            "id": "p1",
            "name": "Flow",
            "children": [{
                "id": "frame-1",
                "type": "frame",
                "name": "Card",
                "x": 100, "y": 100, "w": 400, "h": 300,
                "children": [{
                    "id": "btn-1",
                    "type": "shape",
                    "shape": "rect",
                    "name": "CTA",
                    "x": 40, "y": 50, "w": 160, "h": 48,
                    "fill": "#7155cf"
                }]
            }]
        }]
    });
    let boxes = compute_world_boxes(Designs, &nested_design, 0);
    assert!(boxes.contains_key("frame-1"));
    assert!(boxes.contains_key("btn-1"));
    // Clicking inside btn-1 (world x=160, y=170) hits nested child `btn-1`.
    let hit = hit_test_canvas(Designs, &nested_design, 0, &boxes, &[], (160., 170.), false);
    assert_eq!(hit.as_deref(), Some("btn-1"));

    // Marquee enclosing btn-1 selects it cleanly.
    let marquee_hits =
        marquee_select_ids(Designs, &nested_design, 0, &boxes, (130., 140., 200., 80.));
    assert!(marquee_hits.contains(&"btn-1".to_owned()));

    // 2. All 8 resize handles preserve invariants and respect min_size.
    let base = (100., 100., 200., 100.);
    assert_eq!(
        apply_resize_8(base, Handle8::Nw, 20., 10., 24.),
        (120., 110., 180., 90.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::N, 15., -20., 24.),
        (100., 80., 200., 120.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::Ne, 30., 10., 24.),
        (100., 110., 230., 90.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::E, 40., 99., 24.),
        (100., 100., 240., 100.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::Se, 50., 25., 24.),
        (100., 100., 250., 125.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::S, 99., -30., 24.),
        (100., 100., 200., 70.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::Sw, -20., 15., 24.),
        (80., 100., 220., 115.)
    );
    assert_eq!(
        apply_resize_8(base, Handle8::W, 190., 0., 24.),
        (276., 100., 24., 100.)
    );

    // 3. Smart alignment snap guides fire when dragging near another element's edge.
    let deck = json!({
        "v": 1,
        "size": {"w": 1600, "h": 900},
        "slides": [{
            "id": "s1",
            "elements": [
                {"id": "e1", "type": "shape", "shape": "rect", "frame": {"x": 100, "y": 100, "w": 200, "h": 100}},
                {"id": "e2", "type": "shape", "shape": "rect", "frame": {"x": 100, "y": 300, "w": 200, "h": 100}}
            ]
        }]
    });
    let mut doc = DocumentView {
        kind: Slides,
        id: "deck-snap".into(),
        seq: 1,
        source: deck.to_string(),
        json: deck,
        index: 0,
        images: Artwork::new(),
        image: None,
        thumbs: Vec::new(),
        presenting: false,
        presenter_notes: false,
        presenter_hud: true,
        presenter_started: None,
        jump: String::new(),
        shortcuts: false,
        canvas: CanvasState::default(),
    };
    doc.refresh_world_boxes();
    // Drag e2 horizontally by +4px (within 8px snap threshold of e1's left edge x=100).
    let (dx, _dy, gx, _gy) =
        snap_move_delta(&doc, &["e2".into()], &doc.canvas.world_boxes, 4., 20.);
    assert_eq!(
        dx.round(),
        0.,
        "should snap back to x=100 alignment with e1"
    );
    assert!(!gx.is_empty(), "should report vertical guide line at x=100");
}
