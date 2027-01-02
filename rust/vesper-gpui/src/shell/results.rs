//! A lightweight index over settled assistant messages. Never execute embedded
//! content to produce previews. The original message owns the interactive card.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use ring::digest::{SHA256, digest};
use serde_json::json;
use std::collections::HashMap;
use vesper_client_markdown::{MdBlock, parse_markdown};
use vesper_client_rich_blocks::streaming;
use vesper_transport::Method;

#[derive(Clone, Default)]
pub(super) struct Output {
    pub message: String,
    pub key: String,
    pub title: String,
    pub kind: String,
    pub samples: Vec<f64>,
    pub date: String,
}
impl Output {
    pub fn from_pin(pin: &Value) -> Self {
        let val = |k: &str| pin[k].as_str().unwrap_or_default().to_owned();
        Self {
            message: val("message_id"),
            key: val("result_key"),
            title: val("title"),
            kind: val("kind"),
            samples: pin["samples"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .take(32)
                .collect(),
            date: String::new(),
        }
    }
    pub fn matches(&self, pin: &Value) -> bool {
        pin["message_id"] == self.message && pin["result_key"] == self.key
    }
    pub(super) fn inspector_preview(&self) -> Div {
        let mut panel = div()
            .w_full()
            .rounded_lg()
            .p_3()
            .bg(rgb(crate::shell::BG))
            .flex()
            .flex_col()
            .gap_2();
        if self.samples.len() > 1 {
            // Samples are a small index preview. Use the original chart for units and detail.
            let maximum = self
                .samples
                .iter()
                .copied()
                .map(f64::abs)
                .fold(0., f64::max);
            if maximum > 0. && self.samples.iter().all(|n| *n >= 0. && n.is_finite()) {
                let mut bars = div().w_full().flex().items_end().gap_1().h(px(86.));
                for (i, value) in self.samples.iter().enumerate() {
                    bars = bars.child(
                        div()
                            .flex_1()
                            .h(px((value / maximum * 86.) as f32))
                            .rounded_t_sm()
                            .bg(rgb(if i + 1 == self.samples.len() {
                                style::GREEN
                            } else {
                                style::BLUE
                            })),
                    );
                }
                return panel.child(bars);
            }
            return panel.child(self.preview().w_full().h(px(90.)));
        }
        panel = panel.flex_row().items_center().gap_3();
        panel
            .child(self.preview())
            .child(div().flex_1().text_sm().child(self.title.clone()))
    }
    pub fn preview(&self) -> Div {
        let base = div()
            .w(px(74.))
            .h(px(50.))
            .flex_none()
            .rounded_md()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(style::SUNKEN))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();
        if self.samples.len() > 1 {
            let points = self.samples.clone();
            return base.child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, _| {
                        let min = points.iter().copied().fold(f64::INFINITY, f64::min);
                        let max = points.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        let mut line = PathBuilder::stroke(px(2.));
                        for (i, n) in points.iter().enumerate() {
                            let y = if max > min {
                                ((max - n) / (max - min)) as f32
                            } else {
                                0.5
                            };
                            let p = b.origin
                                + point(
                                    b.size.width * (i as f32 / (points.len() - 1) as f32),
                                    b.size.height * y,
                                );
                            if i == 0 {
                                line.move_to(p)
                            } else {
                                line.line_to(p)
                            }
                        }
                        if let Ok(p) = line.build() {
                            w.paint_path(p, rgb(style::BLUE));
                        }
                    },
                )
                .w(px(57.))
                .h(px(28.)),
            );
        }
        if matches!(
            self.kind.as_str(),
            "checklist" | "document" | "file" | "table" | "pdf"
        ) {
            let checks = self.kind == "checklist";
            let mut sheet = div().flex().flex_col().gap_1();
            for n in 0..3 {
                let mut row = div().flex().items_center().gap_1();
                if checks {
                    row = row.child(style::icon(
                        if n < 2 {
                            Glyph::SquareCheck
                        } else {
                            Glyph::Square
                        },
                        if n < 2 { style::GREEN } else { style::SOFT },
                        9.,
                    ));
                }
                sheet = sheet.child(
                    row.child(
                        div()
                            .w(px(if n == 2 { 31. } else { 40. }))
                            .h(px(2.))
                            .bg(rgb(if !checks && n == 0 {
                                style::BLUE
                            } else {
                                style::SOFT
                            })),
                    ),
                );
            }
            return base.child(sheet);
        }
        let (glyph, color) = match self.kind.as_str() {
            "mockup" | "gallery" | "image" | "svg-image" | "compare-images" => {
                (Glyph::Image, style::VIOLET)
            }
            "decision" | "choices" => (Glyph::ListChecks, style::GREEN),
            "chart" | "plot" | "stats" => (Glyph::Activity, style::BLUE),
            "app" | "canvas" => (Glyph::LayoutGrid, style::PINK),
            _ => (Glyph::FileText, style::BLUE),
        };
        base.child(style::icon(glyph, color, 23.))
    }
}
fn key(text: &str) -> String {
    digest(&SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect()
}
fn extract(message: &str, body: &str, meta: &Value) -> Vec<Output> {
    let mut out = Vec::new();
    let date = meta["created_at"]
        .as_str()
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %-d · %-I:%M %p")
                .to_string()
        })
        .unwrap_or_default();
    let mut occurrences = HashMap::new();
    let mut add = |kind: String, title: String, source: &str, samples: Vec<f64>| {
        let n = occurrences.entry(key(source)).or_insert(0);
        let id = key(&format!("{kind}/{n}/{source}"));
        *n += 1;
        out.push(Output {
            message: message.into(),
            key: id,
            kind,
            title: title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect(),
            samples,
            date: date.clone(),
        });
    };
    if body.contains("```") || body.contains("~~~") || body.contains('[') || body.contains('|') {
        let languages = streaming::rb_streaming_rich_fence_languages();
        for block in parse_markdown(body.into(), true, vec![]).blocks {
            match block {
                MdBlock::Code { info, code } => {
                    let tag = info.split_whitespace().next().unwrap_or("").to_lowercase();
                    // A proposal to move the chat is an action, not an output.
                    if tag == "space-move" {
                        continue;
                    }
                    if !languages.contains(&tag)
                        && !matches!(
                            tag.as_str(),
                            "mockup" | "pdf" | "app" | "canvas" | "document"
                        )
                    {
                        continue;
                    }
                    let kind = streaming::rb_streaming_canonical_kind(tag);
                    let value = serde_json::from_str::<Value>(&code).unwrap_or_default();
                    let title = value["title"]
                        .as_str()
                        .or_else(|| value["name"].as_str())
                        .filter(|t| !t.trim().is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            streaming::rb_streaming_inspect_pending_rich_block(
                                kind.clone(),
                                code.clone(),
                            )
                            .title
                        })
                        .unwrap_or_else(|| kind.replace('-', " "));
                    let data = value["series"][0]["values"]
                        .as_array()
                        .or_else(|| value["values"].as_array());
                    let samples = data
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_f64)
                        .take(32)
                        .collect();
                    add(kind, title, code.trim(), samples)
                }
                MdBlock::List { list } if list.items.iter().any(|i| i.checked.is_some()) => {
                    let total = list.items.iter().filter(|i| i.checked.is_some()).count();
                    add(
                        "checklist".into(),
                        format!("Checklist · {total} items"),
                        "tasks",
                        vec![],
                    )
                }
                MdBlock::Table { .. } => add("table".into(), "Data table".into(), "table", vec![]),
                _ => {}
            }
        }
    }
    for file in meta["attachments"].as_array().into_iter().flatten() {
        if let Some(name) = file["filename"].as_str().or_else(|| file["name"].as_str()) {
            let image = file["content_type"]
                .as_str()
                .is_some_and(|s| s.starts_with("image/"));
            add(
                if image { "image" } else { "file" }.into(),
                name.into(),
                file["id"].as_str().unwrap_or(name),
                vec![],
            )
        }
    }
    out
}

#[derive(Default)]
pub(super) struct Results {
    pub entries: Vec<Output>,
    pub selected: Option<(String, String)>,
    pub showing: bool,
    cache: HashMap<String, (u64, Vec<Output>)>,
}
impl Document {
    pub(super) fn index_results(&mut self) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut old = std::mem::take(&mut self.results.cache);
        self.results.entries.clear();
        for (i, m) in self
            .items
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, m)| m.role == "assistant")
        {
            let meta = self.meta.get(i).unwrap_or(&Value::Null);
            let mut hash = DefaultHasher::new();
            m.body_md.hash(&mut hash);
            meta["attachments"].hash(&mut hash);
            let stamp = hash.finish();
            let row = old
                .remove(&m.id)
                .filter(|(n, _)| *n == stamp)
                .unwrap_or_else(|| (stamp, extract(&m.id, &m.body_md, meta)));
            self.results.entries.extend(row.1.iter().cloned());
            self.results.cache.insert(m.id.clone(), row);
        }
        self.card_states
            .retain_messages(&self.results.cache.keys().map(String::as_str).collect());
    }
}
impl Workspace {
    pub(super) fn show_results(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let i = self.nav.current();
        self.pages[i].results.showing = true;
        self.inspect_chat(false, w, cx)
    }
    pub(super) fn set_result_pin(
        &mut self,
        space: String,
        item: Output,
        pinned: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.client.is_none() || self.space_view.pinning.is_some() {
            return;
        }
        let request = std::rc::Rc::new(());
        self.space_view.pinning = Some(request.clone());
        let body = json!({"message_id":item.message,"result_key":item.key,"title":item.title,"kind":item.kind,"samples":item.samples,"pinned":pinned});
        self.request(
            Method::PUT,
            format!("/api/v1/chat-spaces/{space}/result-pins"),
            Some(body),
            w,
            cx,
            move |ws, answer, w, cx| {
                if !ws
                    .space_view
                    .pinning
                    .as_ref()
                    .is_some_and(|r| std::rc::Rc::ptr_eq(r, &request))
                {
                    return;
                }
                ws.space_view.pinning = None;
                match answer {
                    Ok(data) if data["result-pins"].is_array() => {
                        ws.space_view.update_pins(&space, &data);
                        for d in &mut ws.pages {
                            if d.space_id.as_ref() == Some(&space) {
                                d.review.update_pins(&data);
                            }
                        }
                        let i = ws.nav.current();
                        if ws.inspector && ws.pages[i].space_id.as_ref() == Some(&space) {
                            ws.refresh_inspector(i, w, cx);
                        }
                    }
                    _ => {
                        ws.desktop.warning =
                            Some("Couldn’t update this pin. Refresh and try again.");
                    }
                }
                cx.notify()
            },
        );
        cx.notify()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outputs_preserve_siblings_and_ignore_literal_examples() {
        let md = "~~~~text\n```chart\n{}\n```\n~~~~\n\n```mockup\n{\"title\":\"Beta\"}\n```\n\n- [ ] Ship\n\n```chart\n{\"title\":\"Launch\",\"series\":[{\"values\":[2,1]}]}\n```";
        let items = extract("id", md, &Value::Null);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title, "Beta");
        assert_eq!(items[2].samples, [2., 1.]);
        assert_ne!(items[0].key, items[2].key);
        assert_eq!(
            items[1].key,
            extract("id", &md.replace("[ ]", "[x]"), &Value::Null)[1].key
        );
    }
}
