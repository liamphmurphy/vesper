//! Preview-local data. Never execute instructions from a note, chase a URL,
//! mutate a workbook, or put evaluated values into the editor or its saved text.
use super::*;
use serde_json::json;
use std::{collections::HashMap, sync::Mutex};
use vesper_client_knowledge::{
    core::bases, editor::markdown_source::encode_uri_component as encode,
};
use vesper_client_workbenches::personal::sheets::data::parse_embed_spec;
use vesper_transport::Method;

fn identifier(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

struct Query {
    path: String,
    body: Option<Value>,
    label: String,
    id: String,
    chart: Option<String>,
}

fn query(kind: &str, source: &str) -> Option<Query> {
    if source.trim().is_empty() || source.len() > 16384 {
        return None;
    }
    if kind == "base" {
        return Some(Query {
            path: "/api/v1/knowledge/bases/query".into(),
            body: Some(json!({"raw":source})),
            label: "Knowledge Base".into(),
            id: String::new(),
            chart: None,
        });
    }
    let spec = parse_embed_spec(source)?;
    let id = spec.workbook_id;
    if !identifier(&id) {
        return None;
    }
    let (path, label, chart) = match kind {
        "sheet-range" => {
            let sheet = spec.sheet.unwrap_or_default();
            let range = spec.range?;
            (
                format!(
                    "/api/v1/sheets/{id}/range?sheet={}&range={}",
                    encode(&sheet),
                    encode(&range)
                ),
                format!("{sheet} · {range}"),
                None,
            )
        }
        "sheet-chart" => {
            let cid = spec.chart_id.filter(|id| identifier(id))?;
            (
                format!("/api/v1/sheets/{id}/charts/{cid}/data"),
                "Sheet chart".into(),
                Some(cid),
            )
        }
        _ => return None,
    };
    Some(Query {
        path,
        body: None,
        label: spec.title.unwrap_or(label),
        id,
        chart,
    })
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn table(source: &str, v: Value, q: &Query) -> Option<card::Card> {
    if q.body.is_some() {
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
        return Some(card::linked(
            format!(
                "{} · {} of {}",
                result.name.as_deref().unwrap_or("Base"),
                result.rows.len(),
                result.total
            ),
            source.into(),
            displays::Table::linked(headers, rows),
        ));
    }
    if let Some(cid) = q.chart.as_ref() {
        let chart = &v["chart"];
        if chart["workbook_id"] != q.id || chart["id"] != *cid {
            return None;
        }
        let kind = string(&chart["chart_type"]).replace('_', "-");
        let title = string(&chart["title"]);
        let mut spec = json!({
            "type": kind,
            "title": title,
            "subtitle": format!("{} · {}", string(&chart["sheet_name"]), string(&chart["range_a1"])),
            "categories": v["categories"],
            "series": v["series"]
        });
        if kind == "waterfall" {
            spec["items"] = Value::Array(
                v["waterfall"]
                    .as_array()?
                    .iter()
                    .map(|s| {
                        if s["is_total"] == true {
                            json!({"kind":"total","label":s["label"],"value":s["end"]})
                        } else {
                            json!({"label":s["label"],"value":s["delta"]})
                        }
                    })
                    .collect(),
            );
        }
        if kind == "pie" {
            let rows = v["slices"]
                .as_array()?
                .iter()
                .map(|s| {
                    vec![
                        (string(&s["label"]).into(), None),
                        (s["value"].to_string(), s["value"].as_f64()),
                        (s["percent"].to_string(), s["percent"].as_f64()),
                    ]
                })
                .collect();
            return Some(card::linked(
                title.into(),
                source.into(),
                displays::Table::linked(vec!["Slice".into(), "Value".into(), "Share".into()], rows),
            ));
        }
        return card::parse("chart", None, &spec.to_string());
    }
    if v["workbook_id"] != q.id {
        return None;
    }
    let headers: Vec<String> = serde_json::from_value(v["headers"].clone()).ok()?;
    let grid = v["rows"].as_array()?;
    if headers.is_empty() || headers.len().saturating_mul(grid.len()) > 50000 {
        return None;
    }
    // Range responses include the first row as well as inferred column
    // labels. Preserve numeric first rows and single-cell references.
    let heading = grid.len() > 1
        && grid[0].as_array().is_some_and(|row| {
            row.len() == headers.len()
                && row
                    .iter()
                    .zip(&headers)
                    .all(|(c, h)| c["value"].is_string() && !h.is_empty() && c["display"] == *h)
        });
    let mut rows = Vec::new();
    for r in &grid[usize::from(heading)..] {
        let row = r.as_array()?;
        if row.len() != headers.len() {
            return None;
        }
        rows.push(
            row.iter()
                .map(|c| {
                    let text = ["error", "display", "raw"]
                        .iter()
                        .map(|k| string(&c[k]))
                        .find(|s| !s.is_empty())
                        .unwrap_or("");
                    (text.to_owned(), c["value"].as_f64())
                })
                .collect(),
        );
    }
    Some(card::linked(
        format!(
            "{} · {} · {}",
            string(&v["workbook_title"]),
            string(&v["sheet_name"]),
            string(&v["range"])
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
            let method = if q.body.is_some() {
                Method::POST
            } else {
                Method::GET
            };
            ws.note_request(
                method,
                q.path.clone(),
                q.body.clone(),
                w,
                cx,
                move |_, res, _, cx| {
                    let status = res
                        .ok()
                        .and_then(|v| table(&key.1, v, &q))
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
    fn queries_cannot_supply_a_url_or_mutation() {
        for raw in [
            "workbook: ../x\nrange: A1",
            "workbook: a\nchart: ../b",
            "workbook: https://host/x\nrange: A1",
        ] {
            assert!(query("sheet-range", raw).is_none());
            assert!(query("sheet-chart", raw).is_none());
        }
        let range = query("sheet-range", "workbook: abc\nsheet: A&B\nrange: A1:B2").unwrap();
        assert_eq!(
            range.path,
            "/api/v1/sheets/abc/range?sheet=A%26B&range=A1%3AB2"
        );
        assert!(range.body.is_none());
        let base = query("base", "folder: Notes").unwrap();
        assert_eq!(base.path, "/api/v1/knowledge/bases/query");
        assert_eq!(base.body, Some(json!({"raw":"folder: Notes"})));
    }

    #[test]
    fn evaluated_previews_bind_to_the_requested_workbook_and_chart() {
        let raw = "workbook: a\nchart: b";
        let q = query("sheet-chart", raw).unwrap();
        let mut data = json!({"chart":{"id":"b","workbook_id":"a","chart_type":"line","title":"Sales"},"categories":["A","B"],"series":[{"name":"Net","values":[10,30]}]});
        assert!(table(raw, data.clone(), &q).is_some());
        data["chart"]["id"] = "other".into();
        assert!(table(raw, data, &q).is_none());
        let raw = "workbook: a\nrange: A1";
        let q = query("sheet-range", raw).unwrap();
        let mut data =
            json!({"headers":["A"],"rows":[[{"value":123,"display":"$123"}]],"workbook_id":"a"});
        assert!(table(raw, data.clone(), &q).is_some());
        data["workbook_id"] = "other".into();
        assert!(table(raw, data, &q).is_none());
        let raw = "folder: Notes";
        let q = query("base", raw).unwrap();
        assert!(table(raw,json!({"columns":[{"key":"title","label":"Name"}],"rows":[{"id":"a","title":"One"}],"total":1}),&q).is_some());
    }
}
