//! Preview-local data. Never execute instructions from a note, chase a URL,
//! mutate a Base, or put evaluated values into the editor or its saved text.
use super::*;
use serde_json::json;
use std::{collections::HashMap, sync::Mutex};
use vesper_client_knowledge::core::bases;
use vesper_transport::Method;

struct Query {
    path: String,
    body: Value,
    label: String,
}

fn query(kind: &str, source: &str) -> Option<Query> {
    if kind != "base" || source.trim().is_empty() || source.len() > 16384 {
        return None;
    }
    Some(Query {
        path: "/api/v1/knowledge/bases/query".into(),
        body: json!({"raw":source}),
        label: "Knowledge Base".into(),
    })
}

fn table(source: &str, v: Value) -> Option<card::Card> {
    v["rows"].as_array()?;
    let result: bases::KnowledgeBaseQueryResultWire = serde_json::from_value(v).ok()?;
    let cols = result
        .columns
        .iter()
        .filter(|c| c.hidden != Some(true))
        .collect::<Vec<_>>();
    if cols.is_empty() || cols.len().saturating_mul(result.rows.len()) > 50000 {
        return None;
    }
    let headers = cols
        .iter()
        .map(|c| {
            if c.label.is_empty() {
                c.key.clone()
            } else {
                c.label.clone()
            }
        })
        .collect();
    let rows = result
        .rows
        .iter()
        .map(|r| {
            cols.iter()
                .map(|c| {
                    let cell = bases::cell_value(r, c);
                    (
                        bases::format_value(cell.as_ref()),
                        cell.as_ref().and_then(Value::as_f64),
                    )
                })
                .collect()
        })
        .collect();
    Some(card::linked(
        format!(
            "{} · {} of {}",
            result.name.as_deref().unwrap_or("Base"),
            result.rows.len(),
            result.total
        ),
        source.into(),
        displays::Table::linked(headers, rows),
    ))
}

#[derive(Clone)]
enum Status {
    Loading,
    Loaded(Arc<card::Card>, String),
    Failed,
}
type Key = (String, String);
#[derive(Clone, Default)]
pub(in crate::shell) struct Results(Arc<Mutex<HashMap<Key, Status>>>);
impl Results {
    #[cfg(feature = "snapshots")]
    pub(in crate::shell) fn loaded(&self) -> bool {
        let cache = self.0.lock().unwrap();
        assert!(
            !cache.values().any(|v| matches!(v, Status::Failed)),
            "Linked query failed"
        );
        cache.values().any(|v| matches!(v, Status::Loaded(..)))
    }
    fn fetch(
        &self,
        key: Key,
        refresh: bool,
        owner: WeakEntity<Workspace>,
        w: &mut Window,
        cx: &mut App,
    ) {
        let Some(q) = query(&key.0, &key.1) else {
            return;
        };
        let results = self.clone();
        let _ = owner.update(cx, move |ws, cx| {
            if !ws.has_preview(&results) {
                return;
            }
            {
                let mut cache = results.0.lock().unwrap();
                if cache.contains_key(&key) && !refresh
                    || matches!(cache.get(&key), Some(Status::Loading))
                {
                    return;
                }
                if ws.client.is_none() {
                    cache.insert(key, Status::Failed);
                    cx.notify();
                    return;
                }
                cache.insert(key.clone(), Status::Loading);
            }
            ws.note_request(
                Method::POST,
                q.path.clone(),
                Some(q.body.clone()),
                w,
                cx,
                move |_, res, _, cx| {
                    let status = res
                        .ok()
                        .and_then(|v| table(&key.1, v))
                        .map(|card| {
                            Status::Loaded(
                                Arc::new(card),
                                jiff::Zoned::now().strftime("%H:%M:%S").to_string(),
                            )
                        })
                        .unwrap_or(Status::Failed);
                    results.0.lock().unwrap().insert(key, status);
                    cx.notify();
                },
            );
            cx.notify();
        });
    }
    pub(in crate::shell) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(in crate::shell) fn view(
        &self,
        node: &MarkdownNode,
        owner: WeakEntity<Workspace>,
        _: &mut App,
    ) -> Div {
        let Some(key) = node.data::<Key>().cloned() else {
            return div();
        };
        let Some(q) = query(&key.0, &key.1) else {
            return panel().child(muted(
                "Invalid reference. Check the data block in Edit.".into(),
            ));
        };
        let mut hash = DefaultHasher::new();
        (node.source_range(), &key).hash(&mut hash);
        let mut base = div()
            .min_h(px(12.))
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .relative();
        let status = self.0.lock().unwrap().get(&key).cloned();
        let results = self.clone();
        let mut header = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(muted(q.label));
        if matches!(status, None | Some(Status::Loading)) {
            header = header.child(muted("Loading preview…".into()));
            if status.is_none() {
                base = base.child(
                    canvas(
                        move |bounds, w, cx| {
                            if bounds.intersects(&w.content_mask().bounds) {
                                w.defer(cx, move |w, cx| results.fetch(key, false, owner, w, cx));
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                );
            }
        } else {
            let loaded = matches!(status, Some(Status::Loaded(..)));
            if let Some(Status::Loaded(card, time)) = status {
                header = header.child(muted(format!("Snapshot · {time}")));
                base = base.child(card::View(card, None));
            } else {
                header = header.child(muted("Unavailable. Check access and the source.".into()));
            }
            header = header.child(
                Button::new("refresh-data")
                    .small()
                    .ghost()
                    .label(if loaded { "Refresh" } else { "Retry" })
                    .on_click(move |_, w, cx| {
                        results.fetch(key.clone(), true, owner.clone(), w, cx)
                    }),
            );
        }
        div().child(
            div()
                .id(("linked-data", hash.finish() as usize))
                .flex()
                .flex_col()
                .gap_2()
                .child(header)
                .child(base),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bases_are_linked_queries() {
        assert!(query("sheet-range", "workbook: abc\nrange: A1").is_none());
        assert!(query("sheet-chart", "workbook: abc\nchart: b").is_none());
        let base = query("base", "folder: Notes").unwrap();
        assert_eq!(base.path, "/api/v1/knowledge/bases/query");
        assert_eq!(base.body, json!({"raw":"folder: Notes"}));
    }

    #[test]
    fn evaluated_previews_render_base_rows() {
        let raw = "folder: Notes";
        assert!(table(raw,json!({"columns":[{"key":"title","label":"Name"}],"rows":[{"id":"a","title":"One"}],"total":1})).is_some());
    }
}
