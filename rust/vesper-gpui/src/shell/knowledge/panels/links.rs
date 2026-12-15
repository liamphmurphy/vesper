use super::*;
use logic::{KlBacklinkItem, KlNetworkLink, KlNetworkNode, KlOutgoingLinks};

#[derive(Default)]
pub(super) struct Links {
    pub(super) started: bool,
    network: Option<Result<(Vec<KlBacklinkItem>, KlOutgoingLinks), &'static str>>,
    mentions: Option<Result<Vec<Value>, &'static str>>,
    sections: Vec<KlBacklinkItem>,
    linking: Option<String>,
}

fn network_for(
    page: &str,
    v: &Value,
) -> Result<(Vec<KlBacklinkItem>, KlOutgoingLinks), &'static str> {
    let edges: Vec<_> = v["links"]
        .as_array()
        .ok_or("Missing network links")?
        .iter()
        .filter(|e| e["source"] == page || e["target"] == page)
        .map(|e| KlNetworkLink {
            source: field(e, "source").to_owned(),
            target: e["target"].as_str().map(str::to_owned),
            unresolved: e["unresolved"].as_str().map(str::to_owned),
        })
        .collect();
    let neighbors: std::collections::HashSet<_> = edges
        .iter()
        .flat_map(|e| std::iter::once(e.source.as_str()).chain(e.target.as_deref()))
        .collect();
    let nodes: Vec<_> = v["nodes"]
        .as_array()
        .ok_or("Missing network pages")?
        .iter()
        .filter(|n| neighbors.contains(field(n, "id")) && valid(field(n, "id")))
        .map(|n| KlNetworkNode {
            id: field(n, "id").to_owned(),
            title: field(n, "title").to_owned(),
            path: field(n, "path").to_owned(),
            audience: field(n, "audience").to_owned(),
        })
        .collect();
    Ok((
        logic::backlinks(page, &nodes, &edges),
        logic::outgoing_links(page, &nodes, &edges),
    ))
}

// The network endpoint omits section targets. Supplement its page edges
// with note sources returned by the target-specific backlinks endpoint.
fn section_sources(page: &str, v: &Value) -> Vec<KlBacklinkItem> {
    list(v, "backlinks")
        .iter()
        .filter_map(|m| {
            let source = &m["source"];
            let id = field(m, "source_id");
            if id == page
                || !valid(id)
                || source["artifact_type"] != "note"
                || m["source_kind"] != "artifact"
                || list(m, "anchors").is_empty()
            {
                return None;
            }
            Some(KlBacklinkItem {
                id: id.to_owned(),
                title: field(source, "title").to_owned(),
                path: field(source, "path").to_owned(),
                audience: String::new(),
            })
        })
        .collect()
}

fn combined<'a>(
    incoming: &'a [KlBacklinkItem],
    sections: &'a [KlBacklinkItem],
) -> Vec<&'a KlBacklinkItem> {
    let mut seen = std::collections::HashSet::new();
    let mut items: Vec<_> = incoming
        .iter()
        .chain(sections)
        .filter(|i| seen.insert(i.id.as_str()))
        .collect();
    if !sections.is_empty() {
        items.sort_by_cached_key(|i| i.title.to_lowercase());
    }
    items
}

fn mention_body(id: &str, source: &str) -> Value {
    json!({"ref":id, "source_kind":"artifact", "source_id":source})
}

impl Workspace {
    pub(super) fn fetch_panel_links(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        self.knowledge.panels.links.started = true;
        let agent = self.knowledge.page["audience"] == "agent";
        let stamp = self.panel_stamp();
        let target = id.clone();
        self.note_request(
            Method::GET,
            format!("/api/v1/knowledge/network?include_agent={agent}"),
            None,
            w,
            cx,
            move |ws, result, _, _| {
                if stamp == ws.panel_stamp() {
                    ws.knowledge.panels.links.network =
                        Some(result.and_then(|v| network_for(&target, &v)));
                }
            },
        );
        self.note_request(
            Method::GET,
            format!("/api/v1/knowledge/backlinks?ref={id}&include_agent={agent}"),
            None,
            w,
            cx,
            move |ws, result, _, _| {
                if stamp != ws.panel_stamp() {
                    return;
                }
                let links = &mut ws.knowledge.panels.links;
                if let Ok(v) = &result {
                    links.sections = section_sources(&id, v);
                }
                links.mentions = Some(result.and_then(|v| {
                    Ok(v["unlinked"]
                        .as_array()
                        .ok_or("Missing mentions")?
                        .iter()
                        .filter(|m| {
                            m["source_kind"] == "artifact"
                                && m["source"]["artifact_type"] == "note"
                                && m["source_id"] != id
                                && valid(field(m, "source_id"))
                        })
                        .cloned()
                        .collect())
                }));
            },
        );
    }

    fn panel_link_mention(&mut self, source: &str, w: &mut Window, cx: &mut Cx) {
        if self.panel_locked() || self.knowledge.panels.links.linking.is_some() {
            return;
        }
        let Some(id) = self.inspected_id().map(str::to_owned) else {
            return;
        };
        if !valid(source) || source == id {
            return;
        }
        let stamp = self.panel_stamp();
        self.knowledge.panels.links.linking = Some(source.to_owned());
        self.knowledge.panels.error = None;
        self.note_request(
            Method::POST,
            "/api/v1/knowledge/link-mention".into(),
            Some(mention_body(&id, source)),
            w,
            cx,
            move |ws, result, w, cx| {
                if stamp != ws.panel_stamp() {
                    return;
                }
                let p = &mut ws.knowledge.panels;
                p.links.linking = None;
                match result {
                    Ok(_) => {
                        ws.refresh_note_panels(w, cx);
                        ws.refresh_explorer(w, cx);
                    }
                    Err(e) => p.error = Some(e.to_owned()),
                }
            },
        );
    }

    pub(super) fn inspector_page_row(
        &self,
        key: String,
        id: &str,
        title: &str,
        cx: &mut Cx,
    ) -> impl IntoElement + use<> {
        let id = id.to_owned();
        let disabled =
            self.panel_locked() || !valid(&id) || self.knowledge.panels.links.linking.is_some();
        label(if title.is_empty() {
            "Untitled".to_owned()
        } else {
            title.to_owned()
        })
        .truncate()
        .text_color(rgb(if disabled { MUTED } else { ACCENT }))
        .id(key)
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|d| d.underline())
                .on_click(cx.listener(move |ws, _, w, cx| {
                    if !ws.panel_locked() {
                        ws.open_note(id.clone(), w, cx);
                    }
                }))
        })
    }

    pub(super) fn panel_links(&self, cx: &mut Cx) -> Div {
        let links = &self.knowledge.panels.links;
        let mut view = stack().gap(px(14.));
        match &links.network {
            None => view = view.child(caption("Loading links…")),
            Some(Err(e)) => view = view.child(caption(*e).text_color(rgb(RED))),
            Some(Ok((backlinks, outgoing))) => {
                for (name, items, extra, empty) in [
                    (
                        "Backlinks",
                        combined(backlinks, &links.sections),
                        0,
                        "No other pages link here yet.",
                    ),
                    (
                        "Outgoing links",
                        outgoing.resolved.iter().collect(),
                        outgoing.unresolved.len(),
                        "No outgoing wikilinks on this page.",
                    ),
                ] {
                    view = view.child(section(name, items.len() + extra));
                    if items.is_empty() && extra == 0 {
                        view = view.child(caption(empty));
                    }
                    for item in items {
                        view = view.child(
                            card()
                                .gap(px(2.))
                                .child(self.inspector_page_row(
                                    format!("{name}-{}", item.id),
                                    &item.id,
                                    &item.title,
                                    cx,
                                ))
                                .child(caption(kn::folder_display(&item.path)).truncate()),
                        );
                    }
                }
                for missing in &outgoing.unresolved {
                    view = view.child(
                        card()
                            .flex_row()
                            .items_center()
                            .child(
                                label(missing.clone())
                                    .flex_1()
                                    .truncate()
                                    .text_color(rgb(MUTED)),
                            )
                            .child(caption("Unresolved").rounded_full().bg(rgb(BORDER)).px_2()),
                    );
                }
            }
        }
        match &links.mentions {
            None => view.child(caption("Looking for unlinked mentions…")),
            Some(Err(e)) => view.child(caption(*e).text_color(rgb(RED))),
            Some(Ok(items)) => {
                view = view.child(section("Unlinked mentions", items.len()));
                if items.is_empty() {
                    return view.child(caption("No unlinked mentions found."));
                }
                for item in items {
                    let id = field(item, "source_id").to_owned();
                    let busy = links.linking.as_ref() == Some(&id);
                    view = view.child(
                        card()
                            .gap_1()
                            .child(
                                row()
                                    .child(div().min_w_0().flex_1().child(self.inspector_page_row(
                                        format!("mention-{id}"),
                                        &id,
                                        field(&item["source"], "title"),
                                        cx,
                                    )))
                                    .child(
                                        button(
                                            format!("make-link-{id}"),
                                            if busy { "Linking…" } else { "Link" },
                                            cx,
                                            move |ws, w, cx| ws.panel_link_mention(&id, w, cx),
                                        )
                                        .xsmall()
                                        .disabled(self.panel_locked() || links.linking.is_some()),
                                    ),
                            )
                            .child(
                                caption(
                                    item["snippets"][0].as_str().unwrap_or_default().to_owned(),
                                )
                                .line_clamp(2),
                            ),
                    );
                }
                view
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn section_sources_merge_without_duplicate_or_non_page_links() {
        let sources = section_sources(
            "a",
            &json!({"backlinks":[
                {"source_kind":"artifact","source_id":"b","source":{"artifact_type":"note","title":"B"},"anchors":["topic"]},
                {"source_kind":"artifact","source_id":"a","source":{"artifact_type":"note"},"anchors":["self"]},
                {"source_kind":"artifact","source_id":"d","source":{"artifact_type":"adr"},"anchors":["another"]}
            ]}),
        );
        assert_eq!(sources.len(), 1);
        assert_eq!(combined(&sources, &sources).len(), 1);
        assert_eq!(sources[0].id, "b");
    }

    #[test]
    fn links_are_directional_deduplicated_and_scoped_to_the_page() {
        let (incoming, outgoing) = network_for(
            "a",
            &json!({
                "nodes":[{"id":"b","title":"B"},{"id":"c","title":"C"}],
                "links":[{"source":"a","target":"b"},{"source":"c","target":"a"},
                    {"source":"a","target":"b"},{"source":"a","target":"a"},
                    {"source":"a","unresolved":"Topic"},{"source":"a","unresolved":"topic"},
                    {"source":"c","unresolved":"Hidden"}]
            }),
        )
        .unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].id, "c");
        assert_eq!(outgoing.resolved.len(), 1);
        assert_eq!(outgoing.resolved[0].id, "b");
        assert_eq!(outgoing.unresolved, ["Topic"]);
        assert_eq!(
            mention_body("a", "c"),
            json!({"ref":"a","source_kind":"artifact","source_id":"c"})
        );
    }
}
