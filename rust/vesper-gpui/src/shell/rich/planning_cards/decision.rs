use super::*;
use planning::{RbDecision, RbDecisionOption};
use vesper_client_chat::chat::rich_block::cc_chat_rich_block_knowledge_path;

fn tradeoffs(option: &RbDecisionOption) -> Div {
    stack()
        .gap(px(4.))
        .children(option.pros.iter().map(|s| {
            row()
                .items_start()
                .child(strong("+").text_color(rgb(hig::GREEN)))
                .child(div().flex_1().min_w_0().child(s.clone()))
        }))
        .children(option.cons.iter().map(|s| {
            row()
                .items_start()
                .child(strong("−").text_color(rgb(hig::RED)))
                .child(div().flex_1().min_w_0().child(s.clone()))
        }))
}

fn ledger_input(v: &RbDecision) -> Option<Value> {
    let confidence = v.confidence.filter(|n| (1..=99).contains(n))?;
    let chosen = v.chosen_index()? as usize;
    let name = &v.options[chosen].name;
    Some(json!({
        "title": v.record_title(),
        "chosen_option": name,
        "decision_summary": v.rationale.clone().unwrap_or_else(|| format!("Chose {name}.")),
        "confidence_pct": confidence,
        "review_interval_days": v.review_days(),
        "kill_criteria": v.kill_criteria.as_deref().unwrap_or_default(),
        "alternatives": v.options.iter().enumerate()
            .filter(|(i, _)| *i != chosen)
            .map(|(_, o)| json!({"option": o.name, "reason": o.cons.join("; ")}))
            .collect::<Vec<_>>(),
    }))
}

fn knowledge_input(v: &RbDecision, saved_on: jiff::civil::Date) -> Value {
    let title = v.record_title();
    let path = cc_chat_rich_block_knowledge_path(v.path.clone(), "Decisions".into(), title.clone());
    let chosen = v.chosen_option().map(|o| o.name);
    let status = if chosen.is_some() {
        "decided"
    } else {
        "undecided"
    };
    let mut properties = json!({"type": "decision", "status": status});
    let mut body = format!("- **Status:** {status}\n- **Date:** {saved_on}");
    if let Some(chosen) = chosen {
        properties["chosen"] = json!(chosen);
    }
    if let Some(confidence) = v.confidence {
        body.push_str(&format!("\n- **Confidence:** {confidence}%"));
        properties["confidence"] = json!(confidence);
    }
    if let Ok(review) = saved_on.checked_add(jiff::Span::new().days(v.review_days())) {
        body.push_str(&format!("\n- **Review by:** {review}"));
        properties["review_date"] = json!(review.to_string());
    }
    body.push_str("\n\n");
    body.push_str(&controls::fenced(&v.raw_source, Some("decision")));
    json!({
        "title": title, "path": path, "body_md": body,
        "properties": properties, "tags": ["decision"]
    })
}

// Committing a ledger entry may create both a note and a reminder. Give
// Undo a chance to cancel before the one irreversible request starts.
fn track_button(writes: &Writes, receipt: &Entity<Receipt>, data: Value, cx: &App) -> Button {
    let r = receipt.read(cx);
    let undo = r.queued.is_some();
    let label = if r.id.is_some() {
        "✓ Tracking"
    } else if r.pending {
        "Tracking…"
    } else if undo {
        "Queued · Undo"
    } else {
        "Track decision"
    };
    let receipt = receipt.clone();
    let writes = writes.clone();
    control("track-decision", label)
        .primary()
        .disabled(r.pending || r.id.is_some())
        .debug_selector(move || {
            if undo {
                "undo-decision".into()
            } else {
                "track-decision".into()
            }
        })
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            receipt.update(cx, |r, cx| {
                if r.pending || r.id.is_some() || undo != r.queued.is_some() {
                    return;
                }
                if undo {
                    r.queued = None;
                } else {
                    let writes = writes.clone();
                    let data = data.clone();
                    r.error = None;
                    r.queued = Some(cx.spawn_in(w, async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(6))
                            .await;
                        let _ = cx.update(|w, cx| {
                            let Some(receipt) = this.upgrade() else {
                                return;
                            };
                            receipt.update(cx, |r, cx| {
                                r.queued = None;
                                cx.notify();
                            });
                            writes.submit(
                                &receipt,
                                Method::POST,
                                "/api/v1/war-room/decisions".into(),
                                Some(data),
                                w,
                                cx,
                            );
                        });
                    }));
                }
                cx.notify();
            });
        })
}

pub(in crate::shell::rich) fn decision(
    base: Div,
    v: &RbDecision,
    state: &Entity<controls::State>,
    s: &controls::State,
    reply: Option<&Reply>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let chosen_idx = v.chosen_index().map(|i| i as usize);
    let chosen = chosen_idx.map(|i| &v.options[i]);
    let title = chosen.map_or_else(|| v.record_title(), |o| o.name.clone());
    let subtitle = v
        .title
        .iter()
        .chain(v.question.iter())
        .filter(|t| **t != title)
        .cloned()
        .chain(chosen.map(|_| v.review_label()))
        .collect::<Vec<_>>()
        .join(" · ");
    let mut base = base.child(
        header(title, (!subtitle.is_empty()).then_some(subtitle))
            .when(chosen.is_some(), |d| d.child(pill("Chosen", hig::GREEN))),
    );
    if let Some(confidence) = v.confidence {
        base = base.child(
            row()
                .gap(px(10.))
                .items_stretch()
                .flex_wrap()
                .child(
                    div()
                        .rounded(px(11.))
                        .overflow_hidden()
                        .flex_1()
                        .min_w(px(124.))
                        .h(px(114.))
                        .child(
                            img(story::landscape())
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        ),
                )
                .child(
                    stack()
                        .flex_1()
                        .min_w(px(90.))
                        .min_h(px(114.))
                        .justify_center()
                        .child(ring(
                            confidence as f64 / 100.,
                            format!("{confidence}%"),
                            hig::BLUE,
                        ))
                        .child(muted("Confidence".into())),
                ),
        );
    }
    if let Some(option) = chosen.filter(|o| !o.pros.is_empty() || !o.cons.is_empty()) {
        base = base.child(tradeoffs(option));
    }
    base = base
        .children(v.rationale.clone().map(|text| {
            div()
                .line_height(px(22.))
                .py(px(11.))
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(text)
        }))
        .children(
            v.options
                .iter()
                .enumerate()
                .filter(|(i, _)| Some(*i) != chosen_idx)
                .map(|(i, o)| {
                    let expanded = s.toggled.contains(&i);
                    let state = state.clone();
                    let title = if chosen.is_some() {
                        format!("Alternative · {}", o.name)
                    } else {
                        o.name.clone()
                    };
                    stack()
                        .gap(px(4.))
                        .child(
                            control(("decision-option", i), title)
                                .ghost()
                                .px_0()
                                .icon(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    state.update(cx, |s, cx| {
                                        if !s.toggled.remove(&i) {
                                            s.toggled.insert(i);
                                        }
                                        cx.notify();
                                    });
                                    w.refresh();
                                }),
                        )
                        .when(expanded, |d| d.child(tradeoffs(o).pl(px(20.))))
                }),
        )
        .children(
            v.kill_criteria
                .clone()
                .map(|t| muted(format!("Reconsider if {t}"))),
        );

    if let Some(writes) = Writes::new(reply, window, cx) {
        let mut actions = footer();
        if let Some(data) = ledger_input(v) {
            let track = writes.receipt("track-decision", window, cx);
            let r = track.read(cx);
            actions = actions
                .child(track_button(&writes, &track, data, cx))
                .children(r.error.map(|e| muted(e.into())));
            if r.id.is_some() {
                actions = actions.child(muted(v.review_label()));
            }
        }

        let save = writes.receipt("save-decision", window, cx);
        let r = save.read(cx);
        let button = control(
            "save-decision",
            if r.id.is_some() {
                "✓ Saved to Knowledge"
            } else if r.pending {
                "Saving…"
            } else {
                "Save to Knowledge"
            },
        )
        .disabled(r.pending || r.id.is_some());
        let today = jiff::Zoned::now().date();
        actions = actions
            .child(writes.bind(
                button,
                &save,
                Method::POST,
                "/api/v1/wiki/pages".into(),
                Some(knowledge_input(v, today)),
            ))
            .children(r.error.map(|e| muted(e.into())));
        base = base.child(actions);
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_writes_preserve_alternatives_and_fence() {
        let spec = planning::parse_rb_decision(
            r#"{"title":"Gallery","path":"Project/","options":[{"name":"Cover","chosen":true},{"name":"Tiles","cons":["Small"]}],"confidence":80,"reviewInDays":30}"#.into(),
        )
        .unwrap();
        let record = ledger_input(&spec).unwrap();
        assert_eq!(record["chosen_option"], "Cover");
        assert_eq!(
            record["alternatives"],
            json!([{"option":"Tiles","reason":"Small"}])
        );
        assert_eq!(record["review_interval_days"], 30);
        let saved = knowledge_input(&spec, "2026-12-17".parse().unwrap());
        assert_eq!(saved["path"], "Project/Gallery");
        assert_eq!(saved["properties"]["review_date"], "2027-01-16");
        assert!(
            saved["body_md"]
                .as_str()
                .unwrap()
                .contains(&spec.raw_source)
        );
        assert!(
            ledger_input(&RbDecision {
                confidence: None,
                ..spec
            })
            .is_none()
        );
    }
}
