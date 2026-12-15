use super::*;

pub(super) struct Query {
    text: Entity<InputState>,
    filter: Entity<InputState>,
    title_order: Option<bool>,
    table: Option<Result<Value, &'static str>>,
    loading: bool,
    custom: bool,
    serial: u64,
}

impl Query {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            text: input("Search query…", w, cx, Some(Workspace::submit_panel_query)),
            filter: input("Filter rows…", w, cx, None),
            title_order: None,
            table: None,
            loading: false,
            custom: false,
            serial: 0,
        }
    }
    pub(super) fn invalidate(&mut self) {
        self.loading = false;
        self.table = None;
    }
    pub(super) fn needs_load(&self, page: &Value) -> bool {
        !self.loading
            && self.table.is_none()
            && (self.custom || page["properties"].get("query").is_some())
    }
}

fn search(text: &str, agent: bool) -> Value {
    let trimmed = text.trim();
    let mut query = json!({"limit":50,"include_agent":agent});
    if let Some(tag) = trimmed.strip_prefix('#') {
        query["tag"] = json!(tag);
    } else if !trimmed.is_empty() {
        query["text"] = json!(trimmed);
    }
    query
}

impl Workspace {
    pub(super) fn search_panel_tag(&mut self, tag: &str, w: &mut Window, cx: &mut Cx) {
        let p = &mut self.knowledge.panels;
        p.tab = Tab::Query;
        p.query
            .text
            .update(cx, |s, cx| s.set_value(format!("#{tag}"), w, cx));
        p.query.filter.update(cx, |s, cx| s.set_value("", w, cx));
        self.submit_panel_query(w, cx);
    }
    fn submit_panel_query(&mut self, w: &mut Window, cx: &mut Cx) {
        self.knowledge.panels.query.custom = true;
        self.run_panel_query(w, cx);
    }
    pub(super) fn run_panel_query(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(id) = self.inspected_id().map(str::to_owned) else {
            return;
        };
        let stamp = self.panel_stamp();
        let q = &mut self.knowledge.panels.query;
        q.loading = true;
        q.table = None;
        q.serial = q.serial.wrapping_add(1);
        let serial = q.serial;
        let (method, path, body) = if q.custom {
            (
                Method::POST,
                "/api/v1/knowledge/query".into(),
                Some(search(
                    &q.text.read(cx).value(),
                    self.knowledge.page["audience"] == "agent",
                )),
            )
        } else {
            (
                Method::GET,
                format!("/api/v1/knowledge/pages/{id}/query"),
                None,
            )
        };
        self.note_request(method, path, body, w, cx, move |ws, result, _, _| {
            if stamp != ws.panel_stamp() {
                return;
            }
            let q = &mut ws.knowledge.panels.query;
            if q.serial == serial {
                q.loading = false;
                q.table = Some(result);
            }
        });
    }
    pub(super) fn panel_query(&self, cx: &mut Cx) -> Div {
        let q = &self.knowledge.panels.query;
        let table = q.table.as_ref().and_then(|r| r.as_ref().ok());
        let rows = table.map(|v| list(v, "rows")).unwrap_or_default();
        let inputs: Vec<_> = rows
            .iter()
            .map(|r| logic::KlQueryRowInput {
                id: field(r, "id").into(),
                title: field(r, "title").into(),
                path: field(r, "path").into(),
                audience: field(r, "audience").into(),
                updated_at: field(r, "updated_at").into(),
                properties_json: r["properties"].to_string(),
            })
            .collect();
        let ordered = logic::filter_and_sort_query_row_ids(
            &inputs,
            &q.filter.read(cx).value(),
            if q.title_order.is_some() {
                "title"
            } else {
                "updatedAt"
            },
            None,
            q.title_order.unwrap_or(false),
        );
        let mut view = stack()
            .gap(px(10.))
            .child(section("Query pages", ordered.len()))
            .child(
                row()
                    .child(div().flex_1().min_w_0().child(Input::new(&q.text).small()))
                    .child(
                        button(
                            "run-query",
                            if q.loading { "…" } else { "Run" },
                            cx,
                            Workspace::submit_panel_query,
                        )
                        .primary()
                        .disabled(q.loading),
                    ),
            );
        if q.custom && self.knowledge.page["properties"].get("query").is_some() {
            view = view.child(
                button("saved-query", "Show saved query", cx, |ws, w, cx| {
                    let q = &mut ws.knowledge.panels.query;
                    q.custom = false;
                    q.text.update(cx, |s, cx| s.set_value("", w, cx));
                    q.filter.update(cx, |s, cx| s.set_value("", w, cx));
                    ws.run_panel_query(w, cx);
                })
                .ghost(),
            );
        }
        if q.loading {
            return view.child(caption("Loading results…"));
        }
        if let Some(Err(e)) = q.table.as_ref() {
            return view.child(caption(*e).text_color(rgb(RED)));
        }
        if !rows.is_empty() {
            view = view.child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&q.filter).small()),
                    )
                    .child(
                        button(
                            "sort-query",
                            match q.title_order {
                                None => "Updated ↓",
                                Some(true) => "Title ↑",
                                Some(false) => "Title ↓",
                            },
                            cx,
                            |ws, _, _| {
                                let order = &mut ws.knowledge.panels.query.title_order;
                                *order = match *order {
                                    None => Some(true),
                                    Some(true) => Some(false),
                                    Some(false) => None,
                                };
                            },
                        )
                        .tooltip("Change sort order"),
                    ),
            );
        }
        if ordered.is_empty() {
            return view.child(caption(if table.is_some() {
                "No pages match this query yet."
            } else {
                "Run a query above to inspect matching pages and properties."
            }));
        }
        let columns = logic::query_table_columns(
            &rows
                .iter()
                .filter_map(|r| r["properties"].as_object().cloned())
                .collect::<Vec<_>>(),
            3,
        );
        let by_id: std::collections::HashMap<_, _> =
            rows.iter().map(|r| (field(r, "id"), r)).collect();
        for id in ordered {
            let Some(&r) = by_id.get(id.as_str()) else {
                continue;
            };
            let mut item = card().gap_1().child(self.inspector_page_row(
                format!("query-{id}"),
                &id,
                field(r, "title"),
                cx,
            ));
            for col in &columns {
                let value = logic::format_query_cell(r["properties"].get(col));
                if value != "—" {
                    item = item.child(caption(format!("{col} · {value}")).truncate());
                }
            }
            view = view.child(
                item.child(
                    row()
                        .justify_between()
                        .child(caption(field(r, "audience").to_owned()))
                        .child(caption(when_written(field(r, "updated_at")))),
                ),
            );
        }
        if table.is_some_and(|v| v["has_more"] == true) {
            view = view.child(caption("More results available. Narrow your query."));
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tags_are_server_filters_not_full_text_queries() {
        assert_eq!(
            search(" #work/notes ", true),
            json!({"limit":50,"include_agent":true,"tag":"work/notes"})
        );
        assert_eq!(
            search(" search ", false),
            json!({"limit":50,"include_agent":false,"text":"search"})
        );
    }
}
