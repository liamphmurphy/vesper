use super::*;
use crate::shell::style as hig;
use logic::{KlPendingChangeRef, KlReviewChangeInput, KlReviewInput};
use std::{cell::RefCell, collections::HashMap};

pub(super) struct Reviews {
    pub(super) rejecting: Option<(String, i64)>,
    reason: Entity<InputState>,
    past: bool,
    diffs: RefCell<HashMap<(String, i64), Vec<logic::KlDiffLine>>>,
}

impl Reviews {
    pub(super) fn invalidate(&mut self) {
        self.diffs.get_mut().clear();
    }
    fn change_diff(&self, item: &KlPendingChangeRef, change: &Value) -> Div {
        // Typing feedback repaints the inspector. Compute the word diff once
        // per change, until the next page refresh.
        let mut cache = self.diffs.borrow_mut();
        let lines = cache
            .entry((item.review_id.clone(), item.change_index))
            .or_insert_with(|| logic::diff_lines(field(change, "before"), field(change, "after")));
        history::diff(lines)
    }
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            rejecting: None,
            reason: input(
                "Optional reason for persona…",
                w,
                cx,
                Some(Workspace::reject_panel_change),
            ),
            past: false,
            diffs: Default::default(),
        }
    }
}

fn legacy(r: &Value) -> bool {
    r["state"] == "suggested" && list(r, "changes").is_empty()
}

pub(super) fn has_pending(page: &Value) -> bool {
    list(page, "reviews")
        .iter()
        .any(|r| legacy(r) || list(r, "changes").iter().any(|c| c["state"] == "pending"))
}

fn inputs(page: &Value) -> Vec<KlReviewInput> {
    list(page, "reviews")
        .iter()
        .filter(|r| valid(field(r, "id")) && !legacy(r))
        .map(|r| KlReviewInput {
            id: field(r, "id").to_owned(),
            author_id: field(r, "author_id").to_owned(),
            created_at: field(r, "created_at").to_owned(),
            changes: list(r, "changes")
                .iter()
                .map(|c| KlReviewChangeInput {
                    index: c["index"].as_i64(),
                    state: c["state"].as_str().map(str::to_owned),
                })
                .collect(),
        })
        .collect()
}

fn resolve(id: &str, version: &str, decisions: Value) -> Write {
    Write {
        method: Method::POST,
        path: format!("/api/v1/knowledge/pages/{id}/reviews/{version}/resolve"),
        body: Some(json!({"decisions":decisions})),
    }
}

fn resolve_all(page: &Value, direct: bool, accept: bool) -> Vec<Write> {
    let mut reviews = inputs(page);
    reviews.retain(|i| {
        list(page, "reviews")
            .iter()
            .any(|r| r["id"] == i.id && (r["state"] == "published") == direct)
    });
    logic::bulk_decisions(&reviews, accept)
        .into_iter()
        .map(|batch| resolve(field(page, "id"), &batch.review_id, json!(batch.decisions)))
        .collect()
}

fn permissions(page: &Value, direct: Option<bool>, paused: Option<bool>) -> Write {
    let id = field(page, "id");
    Write {
        method: Method::PUT,
        path: format!("/api/v1/knowledge/pages/{id}/controls"),
        body: Some(
            json!({"direct":direct.unwrap_or(page["direct"] == true), "paused":paused.unwrap_or(page["paused"] == true)}),
        ),
    }
}

impl Workspace {
    fn decide_panel_change(
        &mut self,
        version: &str,
        index: i64,
        accept: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(id) = self.inspected_id() else {
            return;
        };
        if !valid(version) || index < 0 || self.panel_locked() {
            return;
        }
        let reason = self.knowledge.panels.reviews.reason.read(cx).value();
        let decision = logic::single_decision(index, accept, Some(&reason));
        self.write_panel(vec![resolve(id, version, json!([decision]))], w, cx);
    }

    fn reject_panel_change(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some((version, index)) = self.knowledge.panels.reviews.rejecting.clone() {
            self.decide_panel_change(&version, index, false, w, cx);
        }
    }

    fn persona_permissions(&self, cx: &mut Cx) -> Div {
        let page = &self.knowledge.page;
        let paused = page["paused"] == true;
        let direct = page["direct"] == true;
        let mut modes = style::segmented_bar();
        for (mode, name) in [(false, "Suggest edits"), (true, "Edit directly")] {
            modes = modes.child(
                style::segmented_item(
                    SharedString::from(format!("permission-{mode}")),
                    name,
                    direct == mode,
                )
                .disabled(self.panel_locked() || paused || mode == direct)
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.write_panel(
                        vec![permissions(&ws.knowledge.page, Some(mode), None)],
                        w,
                        cx,
                    );
                })),
            );
        }
        card()
            .child(
                row()
                    .justify_between()
                    .child(label("Persona permissions"))
                    .child(
                        button(
                            "persona-pause",
                            if paused { "Resume" } else { "Pause" },
                            cx,
                            move |ws, w, cx| {
                                ws.write_panel(
                                    vec![permissions(&ws.knowledge.page, None, Some(!paused))],
                                    w,
                                    cx,
                                );
                            },
                        )
                        .xsmall()
                        .disabled(self.panel_locked()),
                    ),
            )
            .child(modes)
            .child(caption(if paused {
                "Persona edits are paused on this page."
            } else if direct {
                "Personas can edit immediately. Review and undo changes here."
            } else {
                "Review suggestions before they change this page."
            }))
    }

    fn panel_change_card(
        &self,
        item: &KlPendingChangeRef,
        change: &Value,
        direct: bool,
        cx: &mut Cx,
    ) -> Div {
        let state = &self.knowledge.panels.reviews;
        let index = item.change_index;
        let version = item.review_id.clone();
        let n = index.saturating_add(1);
        if item.is_stale {
            return card()
                .child(label(format!("Change {n} is stale")).text_color(rgb(hig::ORANGE)))
                .child(caption(
                    "This passage changed after the suggestion. Your text was kept.",
                ));
        }
        let key = format!("{version}-{index}");
        let identity = (version.clone(), index);
        let rejecting = state.rejecting.as_ref() == Some(&identity);
        let locked = self.panel_locked();
        let title = if change["kind"] == "property" {
            format!("Property · {}", field(change, "key"))
        } else {
            format!("Change {n}")
        };
        let why = field(change, "why");
        let author = self
            .personas
            .iter()
            .find(|p| p.id == item.author_id)
            .map(|p| p.name.as_str())
            .unwrap_or("Persona");
        let mut view = card()
            .p(px(10.))
            .child(caption(format!("{author} · {}", when_written(&item.created_at))).truncate())
            .child(
                row()
                    .child(label(title).flex_1().truncate())
                    .child(
                        button(
                            format!("yes-{key}"),
                            if direct { "Keep" } else { "Accept" },
                            cx,
                            move |ws, w, cx| ws.decide_panel_change(&version, index, true, w, cx),
                        )
                        .xsmall()
                        .primary()
                        .disabled(locked),
                    )
                    .child(
                        button(
                            format!("no-{key}"),
                            if direct { "Undo" } else { "Reject" },
                            cx,
                            move |ws, w, cx| {
                                let r = &mut ws.knowledge.panels.reviews;
                                r.rejecting = (!rejecting).then(|| identity.clone());
                                r.reason.update(cx, |s, cx| s.set_value("", w, cx));
                                if !rejecting {
                                    r.reason.update(cx, |s, cx| s.focus(w, cx));
                                }
                            },
                        )
                        .xsmall()
                        .disabled(locked),
                    ),
            )
            .child(state.change_diff(item, change))
            .child(
                caption(if why.is_empty() {
                    "No reason given".to_owned()
                } else {
                    format!("Why · {why}")
                })
                .italic(),
            );
        if rejecting {
            view = view
                .child(Input::new(&state.reason).small().disabled(locked))
                .child(
                    row()
                        .justify_end()
                        .child(
                            button("cancel-reason", "Cancel", cx, |ws, _, _| {
                                ws.knowledge.panels.reviews.rejecting = None
                            })
                            .disabled(locked),
                        )
                        .child(
                            button(
                                "submit-reason",
                                if direct { "Undo" } else { "Reject" },
                                cx,
                                Workspace::reject_panel_change,
                            )
                            .danger()
                            .disabled(locked),
                        ),
                );
        }
        view
    }

    pub(super) fn panel_reviews(&self, cx: &mut Cx) -> Div {
        let page = &self.knowledge.page;
        let reviews = inputs(page);
        let pending = logic::pending_changes(&reviews);
        let raw = list(page, "reviews");
        let mut view = stack().gap_3().child(self.persona_permissions(cx));
        if pending.is_empty() && !raw.iter().any(legacy) {
            view = view.child(card().child(label("No pending suggestions")).child(caption(
                "Persona edits and suggested patches appear here for review.",
            )));
        }
        // Group by the actual state when the change was made. The current
        // direct-edit setting can differ from older outstanding reviews.
        for direct in [false, true] {
            let items: Vec<_> = pending
                .iter()
                .filter_map(|i| {
                    let r = raw.iter().find(|r| {
                        r["id"] == i.review_id && (r["state"] == "published") == direct
                    })?;
                    Some((i, list(r, "changes").get(i.change_offset as usize)?))
                })
                .collect();
            if items.is_empty() {
                continue;
            }
            let stale = items.iter().filter(|(i, _)| i.is_stale).count();
            let count = items.len() - stale;
            let mut summary = card()
                .bg(rgb(hig::ORANGE).opacity(0.08))
                .border_color(rgb(hig::ORANGE).opacity(0.31))
                .child(label(format!(
                    "{count} {} change{}",
                    if direct { "applied" } else { "suggested" },
                    if count == 1 { "" } else { "s" }
                )));
            if stale > 0 {
                summary = summary.child(caption(format!(
                    "{stale} stale · page edited after suggestion"
                )));
            }
            if count > 0 {
                let mut bar = row();
                for (accept, name) in [
                    (false, if direct { "Undo all" } else { "Reject all" }),
                    (true, if direct { "Keep all" } else { "Accept all" }),
                ] {
                    bar = bar.child(
                        button(
                            format!("all-{direct}-{accept}"),
                            name,
                            cx,
                            move |ws, w, cx| {
                                ws.write_panel(
                                    resolve_all(&ws.knowledge.page, direct, accept),
                                    w,
                                    cx,
                                );
                            },
                        )
                        .when(accept, |b| b.primary())
                        .disabled(self.panel_locked()),
                    );
                }
                summary = summary.child(bar);
            }
            view = view.child(summary);
            for (item, c) in items {
                view = view.child(self.panel_change_card(item, c, direct, cx));
            }
        }
        for r in raw.iter().filter(|r| legacy(r) && valid(field(r, "id"))) {
            let version = field(r, "id");
            let mut actions = row();
            for decision in ["reject", "accept"] {
                let path = format!("/api/v1/wiki/suggestions/{version}/{decision}");
                actions = actions.child(
                    button(
                        format!("{version}-{decision}"),
                        if decision == "accept" {
                            "Accept"
                        } else {
                            "Reject"
                        },
                        cx,
                        move |ws, w, cx| {
                            ws.write_panel(
                                vec![Write {
                                    method: Method::POST,
                                    path: path.clone(),
                                    body: None,
                                }],
                                w,
                                cx,
                            )
                        },
                    )
                    .when(decision == "accept", |b| b.primary())
                    .disabled(self.panel_locked()),
                );
            }
            view = view.child(
                card()
                    .child(label("Whole-page suggestion"))
                    .child(self.version_comparison(version, true, cx))
                    .child(actions),
            );
        }
        let past = logic::past_review_ids(&reviews);
        if !past.is_empty() {
            let expanded = self.knowledge.panels.reviews.past;
            view = view.child(
                button(
                    "past-reviews",
                    format!(
                        "{} Past reviews ({})",
                        if expanded { "▾" } else { "▸" },
                        past.len()
                    ),
                    cx,
                    move |ws, _, _| ws.knowledge.panels.reviews.past = !expanded,
                )
                .ghost(),
            );
            if expanded {
                for r in raw.iter().filter(|r| past.iter().any(|id| r["id"] == *id)) {
                    view = view.child(
                        card()
                            .child(label(
                                r["review_state"]
                                    .as_str()
                                    .unwrap_or(field(r, "state"))
                                    .to_owned(),
                            ))
                            .child(caption(format!(
                                "{} changes · {}",
                                list(r, "changes").len(),
                                when_written(field(r, "created_at"))
                            ))),
                    );
                }
            }
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_batches_skip_stale_and_separate_applied_from_suggested() {
        let page = json!({"id":"a","direct":true,"reviews":[
            {"id":"s","state":"suggested","changes":[{"state":"accepted"},{"state":"stale"},{"state":"pending","index":2}]},
            {"id":"p","state":"published","changes":[{"state":"pending"}]},
            {"id":"stale","state":"suggested","changes":[{"state":"stale"}]}
        ]});
        let suggestions = resolve_all(&page, false, true);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(
            suggestions[0].path,
            "/api/v1/knowledge/pages/a/reviews/s/resolve"
        );
        assert_eq!(
            suggestions[0].body,
            Some(json!({"decisions":[{"index":2,"accept":true}]}))
        );
        let undo = resolve_all(&page, true, false);
        assert_eq!(undo.len(), 1);
        assert_eq!(
            undo[0].body,
            Some(json!({"decisions":[{"index":0,"accept":false}]}))
        );
    }

    #[test]
    fn pausing_keeps_the_edit_policy() {
        let p = permissions(&json!({"id":"a","direct":true}), None, Some(true));
        assert_eq!(p.path, "/api/v1/knowledge/pages/a/controls");
        assert_eq!(p.body, Some(json!({"direct":true,"paused":true})));
    }
}
