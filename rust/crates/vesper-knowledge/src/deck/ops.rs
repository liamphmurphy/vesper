//! Port of `server/internal/deck/ops.go`: the ops a persona edits a deck
//! with, keyed by stable ids.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use vesper_core::error::AppError;

use super::schema::{Deck, Element, Slide, Theme, bounds, invalid, new_id, parse};
use super::styles::apply_style;
use super::templates::{THEME_ORDER, placeholders, theme_named, theme_preset};

/// One persona edit to a deck.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Op {
    /// `set_theme`, `insert_slide`, `set_slide`, `move_slide`,
    /// `remove_slide`, `insert_element`, `set_element` or `remove_element`.
    pub op: String,
    /// The slide or element acted on.
    pub id: String,
    /// insert/move: the slide or element to follow; empty puts it first.
    pub after: String,
    /// insert_element: the slide to add to.
    pub slide: String,
    /// The slide, element, theme or fields to set.
    pub value: Map<String, Value>,
}

fn op_err(i: usize, msg: impl std::fmt::Display) -> AppError {
    invalid(format!("op {}: {msg}", i + 1))
}

/// Round-trips `v` through JSON into `T`, refusing unknown fields.
fn convert<T: DeserializeOwned>(v: &Map<String, Value>) -> Result<T, String> {
    serde_json::from_value(Value::Object(v.clone())).map_err(|e| e.to_string())
}

/// Sets `fields` on a copy of `cur` (as a JSON object), keeping id and type.
fn merge<C: Serialize, T: DeserializeOwned>(
    cur: &C,
    fields: &Map<String, Value>,
) -> Result<T, String> {
    let Value::Object(mut m) = serde_json::to_value(cur).map_err(|e| e.to_string())? else {
        return Err("not an object".into());
    };
    for (k, v) in fields {
        if k == "id" || k == "type" {
            if m.get(k) != Some(v) {
                return Err(format!(
                    "{k} can't be changed; remove the element and insert a new one"
                ));
            }
            continue;
        }
        if v.is_null() {
            m.remove(k);
        } else {
            m.insert(k.clone(), v.clone());
        }
    }
    convert(&m)
}

/// Where an element sits: its slide, its index among the slide's elements
/// and, for an element inside a group, its index in the group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Found {
    pub slide: usize,
    pub element: usize,
    pub child: Option<usize>,
}

impl Deck {
    /// Finds an element by id, wherever it is.
    pub(crate) fn find_element(&self, id: &str) -> Option<Found> {
        for (i, s) in self.slides.iter().enumerate() {
            for (j, e) in s.elements.iter().enumerate() {
                if e.id == id {
                    return Some(Found {
                        slide: i,
                        element: j,
                        child: None,
                    });
                }
                if let Some(k) = e.elements.iter().position(|c| c.id == id) {
                    return Some(Found {
                        slide: i,
                        element: j,
                        child: Some(k),
                    });
                }
            }
        }
        None
    }

    fn element_at(&mut self, f: Found) -> &mut Element {
        let e = &mut self.slides[f.slide].elements[f.element];
        match f.child {
            Some(k) => &mut e.elements[k],
            None => e,
        }
    }
}

/// Runs ops in order on a deck body; the result is validated as a whole.
pub fn apply(body: &str, ops: &[Op]) -> Result<String, AppError> {
    let mut d = parse(body)?;
    for (i, op) in ops.iter().enumerate() {
        d.apply_op(op).map_err(|e| op_err(i, e))?;
    }
    d.validate()?;
    d.encode()
}

fn insert_at<T>(list: &mut Vec<T>, after: Option<usize>, v: T) {
    list.insert(after.map_or(0, |a| a + 1), v);
}

fn assign_child_ids(e: &mut Element) {
    for c in &mut e.elements {
        if c.id.is_empty() {
            c.id = new_id("e");
        }
    }
}

impl Deck {
    fn after_slide(&self, after: &str) -> Result<Option<usize>, String> {
        if after.is_empty() {
            return Ok(None);
        }
        self.slide_index(after)
            .map(Some)
            .ok_or_else(|| format!("no slide {after}"))
    }

    fn apply_op(&mut self, op: &Op) -> Result<(), String> {
        match op.op.as_str() {
            "set_theme" => {
                let preset = op.value.get("preset").and_then(Value::as_str);
                let t: Theme = match preset {
                    Some(name) if op.value.len() == 1 => {
                        let Some(_) = theme_preset(name) else {
                            return Err(format!(
                                "unknown theme {name:?}; built-in themes: {}",
                                THEME_ORDER.join(", ")
                            ));
                        };
                        theme_named(name)
                    }
                    _ => merge(&self.theme, &op.value)?,
                };
                self.theme = t;
            }
            "insert_slide" => {
                let after = self.after_slide(&op.after)?;
                let mut s: Slide =
                    convert(&op.value).map_err(|e| format!("value isn't a slide: {e}"))?;
                if s.id.is_empty() {
                    s.id = new_id("s");
                }
                // Go distinguishes a missing `elements` (nil: use the layout's
                // placeholders) from an explicit empty list.
                if !matches!(op.value.get("elements"), Some(Value::Array(_))) {
                    s.elements = placeholders(&s.layout, "");
                }
                for e in &mut s.elements {
                    if e.id.is_empty() {
                        e.id = new_id("e");
                    }
                    assign_child_ids(e);
                }
                insert_at(&mut self.slides, after, s);
            }
            "set_slide" => {
                let i = self
                    .slide_index(&op.id)
                    .ok_or_else(|| format!("no slide {}", op.id))?;
                if op.value.contains_key("elements") {
                    return Err(
                        "change elements with insert_element, set_element and remove_element"
                            .into(),
                    );
                }
                let mut s: Slide = merge(&self.slides[i], &op.value)?;
                if s.layout != self.slides[i].layout {
                    relayout(&mut s);
                }
                self.slides[i] = s;
            }
            "move_slide" => {
                let i = self
                    .slide_index(&op.id)
                    .ok_or_else(|| format!("no slide {}", op.id))?;
                let s = self.slides.remove(i);
                let after = self.after_slide(&op.after)?;
                insert_at(&mut self.slides, after, s);
            }
            "remove_slide" => {
                let i = self
                    .slide_index(&op.id)
                    .ok_or_else(|| format!("no slide {}", op.id))?;
                self.slides.remove(i);
            }
            "insert_element" => {
                let i = self.slide_index(&op.slide).ok_or_else(|| {
                    format!("no slide {:?} (set slide to the slide's id)", op.slide)
                })?;
                let mut e: Element =
                    convert(&op.value).map_err(|e| format!("value isn't an element: {e}"))?;
                if e.id.is_empty() {
                    e.id = new_id("e");
                }
                assign_child_ids(&mut e);
                let mut group: Option<usize> = None;
                let mut after = self.slides[i].elements.len().checked_sub(1);
                if !op.after.is_empty() {
                    match self.find_element(&op.after) {
                        Some(f) if f.slide == i => {
                            // After an element inside a group puts the new one in that group.
                            if f.child.is_some() {
                                group = Some(f.element);
                                after = f.child;
                            } else {
                                after = Some(f.element);
                            }
                        }
                        _ => {
                            return Err(format!("no element {} on slide {}", op.after, op.slide));
                        }
                    }
                }
                let list = match group {
                    Some(j) => &mut self.slides[i].elements[j].elements,
                    None => &mut self.slides[i].elements,
                };
                insert_at(list, after, e);
            }
            "set_element" => {
                let f = self
                    .find_element(&op.id)
                    .ok_or_else(|| format!("no element {}", op.id))?;
                // {"style": id} applies a style preset, after any other fields.
                let mut fields = op.value.clone();
                let mut style = String::new();
                if let Some(v) = fields.remove("style") {
                    match v {
                        Value::String(s) => style = s,
                        _ => return Err("style must be a style name".into()),
                    }
                }
                let cur = self.element_at(f);
                let mut e: Element = merge(&*cur, &fields)?;
                // A group's frame is its children's box: setting it moves and scales them.
                if fields.contains_key("frame") && e.is_group() {
                    let to = e.frame;
                    e.frame = bounds(&e.elements);
                    e.scale_children(to);
                }
                if !style.is_empty() {
                    apply_style(&mut e, &style)?;
                }
                *cur = e;
            }
            "remove_element" => {
                let f = self
                    .find_element(&op.id)
                    .ok_or_else(|| format!("no element {}", op.id))?;
                let els = &mut self.slides[f.slide].elements;
                match f.child {
                    None => {
                        els.remove(f.element);
                    }
                    Some(k) => {
                        let g = &mut els[f.element];
                        g.elements.remove(k);
                        // A group left with one element dissolves into it.
                        if g.elements.len() == 1 {
                            let only = g.elements.remove(0);
                            els[f.element] = only;
                        }
                    }
                }
            }
            other => {
                return Err(format!(
                    "unknown op {other:?}; use set_theme, insert_slide, set_slide, move_slide, remove_slide, insert_element, set_element or remove_element"
                ));
            }
        }
        Ok(())
    }
}

/// Moves a slide's placeholders to where its new layout puts them, matching
/// by role, and adds the layout's missing placeholders. Elements that aren't
/// placeholders stay where they are.
fn relayout(s: &mut Slide) {
    let fresh = placeholders(&s.layout, "");
    let mut used: Vec<String> = Vec::new();
    // An unfilled image placeholder has nothing to keep: drop it when the
    // new layout has no image slot, rather than leave an invisible box.
    if !fresh.iter().any(|f| f.placeholder == "image") {
        s.elements
            .retain(|e| !(e.placeholder == "image" && e.kind == "text"));
    }
    for e in &mut s.elements {
        if e.placeholder.is_empty() {
            continue;
        }
        if let Some(f) = fresh
            .iter()
            .find(|f| f.placeholder == e.placeholder && !used.contains(&f.placeholder))
        {
            e.frame = f.frame;
            used.push(f.placeholder.clone());
        }
    }
    for f in fresh {
        if !used.contains(&f.placeholder) {
            used.push(f.placeholder.clone());
            s.elements.push(f);
        }
    }
}
