use super::*;
use Decision::*;
use Kind::*;
use vesper_client_workbenches::personal::agents::skills::*;

#[derive(IntoElement)]
struct ViewChanges {
    key: String,
    owner: WeakEntity<Workspace>,
}

impl RenderOnce for ViewChanges {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        // Mouse activation doesn't focus GPUI buttons. Track the exact button
        // across renders so keyboard navigation can resume on the card.
        let origin = w
            .use_keyed_state(self.key.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        Button::new(self.key)
            .small()
            .ghost()
            .text_color(rgb(style::BLUE))
            .label("Review changes")
            .debug_selector(|| "push-view-changes".into())
            .track_focus(&origin)
            .on_click(move |_, w, cx| {
                let _ = self.owner.update(cx, |ws, cx| {
                    ws.inspector_origin = Some(origin.clone());
                    ws.inspect_chat(true, w, cx);
                    w.focus(&ws.inspector_close, cx);
                });
            })
    }
}

fn first<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|k| field(v, k))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}
fn lines(v: &Value, k: &str) -> String {
    array(v, k)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" · ")
}
fn skill(v: &Value) -> ProposalDisplayOut {
    proposal_display(&ProposalDisplayInput {
        kind: field(v, "kind").into(),
        scope: field(v, "scope").into(),
        target_id: field(v, "target_id").into(),
        project_key: v["project_key"].as_str().map(str::to_owned),
        replaces_skill: v["replaces_skill"].as_str().map(str::to_owned),
        guard_status: field(v, "guard_status").into(),
        resolved_skill_count: v["resolved_skill_count"].as_i64().unwrap_or_default(),
        max_skills: v["max_skills"].as_i64().unwrap_or(i64::MAX),
        source_kind: v["source_kind"].as_str().map(str::to_owned),
    })
}

pub(super) fn label(t: &Ticket, a: Decision) -> String {
    let v = t.data();
    match a {
        Approve => match t.kind {
            Calendar if v["kind"] == "delete_event" => "Delete event",
            Skill if skill(v).is_curator_cleanup => "Approve removal",
            Skill => "Approve skill",
            Push => "Push once",
            Goal if v["draft_contract"]["updates_goal_id"].is_string() => "Apply changes",
            Goal if wisp::is_draft(v) => "Release background task",
            Goal => "Start goal",
            Secret => "Save secret",
            Connector if v["auth_kind"] == "oauth" => "Connect with OAuth",
            Connector => "Add connector",
            Character => "Apply character",
            Gate => "Apply gates",
            Persona => "Approve persona",
            _ => "Approve",
        },
        OverridePush if inspector::gate_inconclusive(&v["gate_report"]) => {
            "Proceed without local gate checks"
        }
        OverridePush => "Override failed gates and push once",
        AlwaysPush => "Always allow pushes to this repository",
        Reject => match t.kind {
            Vm | Push => "Deny",
            Goal => "Dismiss",
            _ => "Reject",
        },
        Batch => {
            let deletions = t
                .rows
                .iter()
                .filter(|v| v["kind"] == "delete_event")
                .count();
            let creates = t
                .rows
                .iter()
                .filter(|v| matches!(field(v, "kind"), "create_event" | "create_reminder"))
                .count();
            let edits = t.rows.len() - creates - deletions;
            let mut actions = vec![];
            if deletions > 0 {
                actions.push(format!("Delete {deletions}"));
            }
            if creates > 0 {
                actions.push(format!("Create {creates}"));
            }
            if edits > 0 {
                actions.push(format!("Update {edits}"));
            }
            return format!("Review batch · {}", actions.join(" · "));
        }
        Scope(s) => match s {
            "once" => "Allow once",
            "chat" => "Allow in chat",
            "space" => "Save to Space",
            "repo" => "Save to repository",
            "persona" => "Allow for persona",
            _ => "Always allow",
        },
        Stop => "Stop",
        GoalAction(a) => match a {
            "suppress" => "Don’t suggest in this chat",
            "accept-done" => "Accept as done",
            "continue" => "Continue",
            "continue-edited" => "Edit brief and continue",
            "pause" => "Pause",
            "retry_now" => "Retry now",
            "extend_budget" => "Add 4 iterations, 2M tokens and $10",
            "stop_and_draft_pr" => "Stop and draft PR",
            "custom_reply" => "Reply",
            _ => "Stop",
        },
        WorkflowChoice("approve") => "Approve step",
        WorkflowChoice("changes") => "Request changes",
        WorkflowChoice(_) => "Reject step",
    }
    .into()
}

pub(in crate::shell) fn all_day_dates(
    event: &Value,
) -> Option<(jiff::civil::Date, jiff::civil::Date)> {
    if event["all_day"] != true {
        return None;
    }
    let zone = jiff::tz::TimeZone::get(field(event, "timezone")).ok();
    let date = |key| {
        let raw = field(event, key);
        if let Some(zone) = &zone
            && let Ok(ts) = raw.parse::<jiff::Timestamp>()
        {
            return Some(ts.to_zoned(zone.clone()).date());
        }
        raw.get(..10)?.parse::<jiff::civil::Date>().ok()
    };
    let start = date("start_at")?;
    let last = date("end_at")
        .and_then(|d| d.yesterday().ok())
        .unwrap_or(start)
        .max(start);
    Some((start, last))
}

pub(in crate::shell) fn calendar_unresolved(v: &Value) -> bool {
    matches!(
        field(v, "kind"),
        "delete_event" | "update_event" | "complete_reminder"
    ) && field(&v["target"], "title").is_empty()
}

pub(in crate::shell) fn calendar_summary(v: &Value) -> String {
    let kind = field(v, "kind");
    let action = match kind {
        "create_event" => "Create event",
        "delete_event" => "Delete event",
        "update_event" => "Update event",
        "create_reminder" => "Create reminder",
        "complete_reminder" if payload(v)["completed"] == false => "Reopen reminder",
        "complete_reminder" => "Complete reminder",
        _ => "Calendar change",
    };
    let mut summary = vec![action.to_string()];
    if v["target"].is_object() {
        summary.push(calendar_details(&v["target"]));
    }
    if calendar_unresolved(v) {
        summary.push("Target unavailable · refresh before approval".into());
    }
    if !matches!(kind, "delete_event" | "complete_reminder") {
        let info = calendar_details(payload(v));
        if kind == "update_event" {
            summary.push(format!("Change to {info}"))
        } else {
            summary.push(info)
        }
    }
    summary.join(" · ")
}
fn calendar_details(event: &Value) -> String {
    let mut parts = vec![first(event, &["title", "summary"]).to_owned()];
    if let Some((start, last)) = all_day_dates(event) {
        let range = if start == last {
            start.to_string()
        } else {
            format!("{start} – {last}")
        };
        parts.push(format!("{range} · all day"));
    } else {
        for k in ["start_at", "end_at", "due_at"] {
            let t = field(event, k);
            if t.is_empty() {
                continue;
            }
            let time = t
                .parse::<jiff::Timestamp>()
                .map(|ts| {
                    ts.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%a %b %-d, %-I:%M %p %Z")
                        .to_string()
                })
                .unwrap_or_else(|_| t.into());
            parts.push(time);
        }
    }
    parts.push(
        first(
            event,
            &["calendar_name", "calendar_id", "list_name", "list_id"],
        )
        .into(),
    );
    parts.push(field(event, "location").into());
    for key in [
        "notes",
        "recurrence_rule",
        "url",
        "attendees",
        "priority",
        "status",
        "clear_coords",
    ] {
        if let Some(value) = event.get(key).filter(|v| !v.is_null()) {
            parts.push(format!(
                "{} · {}",
                key.replace('_', " "),
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            ));
        }
    }
    parts.retain(|x| !x.is_empty());
    parts.join(" · ")
}
pub(super) fn summary(t: &Ticket) -> String {
    let v = t.data();
    let mut parts = vec![];
    match t.kind {
        Skill => {
            let s = skill(v);
            if s.is_curator_cleanup {
                parts.push("Remove skill".into());
            }
            parts.push(field(v, "name").into());
            let target = field(v, "target_id");
            if s.scope_display_label.contains(target) {
                parts.push(s.scope_display_label);
            } else {
                parts.push(format!("{} · {target}", s.scope_display_label));
            }
            if let Some(source) = s.source_badge_label {
                parts.push(source)
            }
            if !field(v, "replaces_skill").is_empty() {
                parts.push(format!("Replaces {}", field(v, "replaces_skill")))
            }
        }
        Mining => {
            let m = mining_job_display(&MiningJobDisplayInput {
                status: field(v, "status").into(),
                source_kind: field(v, "source_kind").into(),
            });
            parts.extend([m.activity_headline, m.source_label])
        }
        Calendar => {
            return t
                .rows
                .iter()
                .map(calendar_summary)
                .collect::<Vec<_>>()
                .join("\n");
        }
        Vm => parts.extend([
            first(v, &["capability", "kind"]).replace('_', " "),
            lines(v, "packages"),
            if !array(v, "remove_packages").is_empty() {
                format!("Remove {}", lines(v, "remove_packages"))
            } else {
                String::new()
            },
            if v["replace_packages"] == true {
                "Replace existing packages".into()
            } else {
                String::new()
            },
            v["resource_overrides"]
                .as_object()
                .filter(|m| !m.is_empty())
                .map(|m| {
                    m.iter()
                        .map(|(k, val)| format!("{}={val}", k.replace('_', " ")))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .unwrap_or_default(),
            field(v, "repo_key").into(),
            field(v, "space_id").into(),
            field(v, "state").into(),
        ]),
        Goal if v["draft_contract"].is_null() => parts.push(format!(
            "{} · {} · Iteration {} of {}",
            field(v, "title"),
            field(v, "status").replace('_', " "),
            v["current_iteration"],
            v["max_iterations"]
        )),
        Goal if wisp::is_draft(v) => {
            let draft = &v["draft_contract"];
            parts.push(field(draft, "title").into());
            if draft["updates_goal_id"].is_null() {
                parts.push(wisp::budget(draft));
                parts.push(
                    if draft["worker_speed"] == "fast" {
                        "Fast"
                    } else {
                        "Standard"
                    }
                    .into(),
                );
            }
        }
        Goal => {
            let draft = &v["draft_contract"];
            parts.push(field(draft, "title").into());
            parts.push(format!(
                "{} iterations · {} tokens · ${} · {} s",
                draft["max_iterations"],
                draft["max_tokens"],
                draft["max_spend_usd"],
                draft["max_wall_clock_sec"]
            ))
        }
        Learning => parts.extend([
            field(v, "topic").to_owned(),
            match field(v, "level") {
                "new" => "New to it",
                "some" => "Some background",
                "experienced" => "Experienced",
                _ => "",
            }
            .to_owned(),
            v["minutes_budget"]
                .as_i64()
                .map(|m| format!("{m} min"))
                .unwrap_or_default(),
        ]),
        Push => parts.push(field(v, "title").into()),
        _ => {
            for key in [
                "name",
                "title",
                "summary",
                "stage",
                "stage_note",
                "repository",
                "url",
                "host",
                "placement",
                "placement_key",
                "kind",
                "auth_kind",
                "state",
            ] {
                let s = field(v, key);
                if !s.is_empty() && !parts.iter().any(|p| p == s) {
                    parts.push(s.into())
                }
            }
            for key in ["target_persona", "target_space", "graph"] {
                parts.push(first(&v[key], &["name", "title"]).into())
            }
            if let Some((node, _, _)) = gate(v) {
                parts.push(first(node, &["label", "name", "id"]).into())
            }
        }
    }
    parts.retain(|s| !s.is_empty());
    if parts.is_empty() {
        parts.push(t.kind.title().into())
    }
    parts.join(" · ")
}

fn review_status(t: &Ticket, warn: bool) -> (u32, &'static str) {
    let v = t.data();
    if warn {
        return (style::RED, "Blocked");
    }
    if t.kind == Learning {
        return match field(v, "state") {
            "outline_ready" => (style::ORANGE, "Needs you"),
            "ready" => (style::GREEN, "Ready"),
            "failed" => (style::RED, "Failed"),
            "stopped" => (MUTED, "Stopped"),
            _ => (style::BLUE, "Building"),
        };
    }
    if t.kind == Push && !inspector::push_allowed(v) {
        return if inspector::push_overridable(v) {
            (style::ORANGE, "Needs override")
        } else {
            (style::RED, "Blocked")
        };
    }
    match first(v, &["state", "status"]) {
        "failed" => (style::RED, "Failed"),
        "denied" => (style::RED, "Denied"),
        "blocked" => (style::RED, "Blocked"),
        "installed" => (style::GREEN, "Installed"),
        "approved" => (style::GREEN, "Approved"),
        "done" | "completed" => (style::GREEN, "Done"),
        "queued" => (MUTED, "Queued"),
        _ if pending(t.kind, v) => (style::ORANGE, "Needs you"),
        "running" => (style::BLUE, "Running"),
        _ => (MUTED, "Details"),
    }
}

/// Where a module's build is, in the person's terms. A failure's reason
/// comes from its `error` field instead.
fn learning_progress(state: &str) -> Option<&'static str> {
    Some(match state {
        "scoping" => "Drafting an outline.",
        "outline_ready" => "The outline is ready. Approve it in Learn and the lessons get written.",
        "researching" => "Gathering sources.",
        "authoring" => "Writing the lessons.",
        "verifying" => "Checking the lessons against their sources.",
        "ready" => "Ready to start.",
        "stopped" => "Stopped before it was finished.",
        _ => return None,
    })
}

fn actions(t: &Ticket) -> Vec<Decision> {
    match t.kind {
        Push => vec![Approve, OverridePush, AlwaysPush, Reject],
        Mining | Video | Learning => vec![],
        Audio => vec![Stop],
        Goal if t.data()["draft_contract"].is_null() => goal_actions(t.data()),
        Goal if t.data()["mode"] != "contract" => vec![Approve, Reject, GoalAction("suppress")],
        Goal => vec![Approve, Reject],
        Vm => scopes(t.data())
            .into_iter()
            .map(Scope)
            .chain([Reject])
            .collect(),
        Workflow => {
            let mut a = vec![];
            if let Some((_, ok, changes)) = gate(t.data()) {
                if ok {
                    a.push(WorkflowChoice("approve"))
                }
                if changes {
                    a.push(WorkflowChoice("changes"))
                }
                a.push(WorkflowChoice("reject"))
            }
            a.push(Stop);
            a
        }
        _ => vec![Approve, Reject],
    }
}

impl Workspace {
    pub(in crate::shell) fn message_cards(
        &self,
        i: usize,
        mid: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let d = &self.pages[i];
        if d.existing.as_ref() != Some(&d.proposals.chat)
            || d.deleted
            || mid.is_empty()
            || d.proposals.anchors.is_empty()
        {
            return vec![];
        }
        (0..d.cards(Some(mid)).count())
            .map(|ix| self.proposal_card(i, ix, Some(mid), cx))
            .collect()
    }

    pub(in crate::shell) fn proposal_card(
        &self,
        i: usize,
        ix: usize,
        anchor: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let d = &self.pages[i];
        let p = &d.proposals;
        let frame = div().w_full().flex().justify_center().mb_3();
        let Some((kind, v)) = d.cards(anchor).nth(ix) else {
            let mut panel = div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .min_w_0()
                .max_w(px(self.hub.appearance.column()))
                .p_3()
                .rounded(px(13.))
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(SURFACE))
                .text_sm()
                .text_color(rgb(TEXT));
            if !d.canvases.is_empty() && ix == d.cards(None).count() {
                let mut strip = div().flex().flex_wrap().gap_2();
                for canvas in &d.canvases {
                    let id = field(canvas, "id").to_owned();
                    if !valid(&id) {
                        continue;
                    }
                    let title = first(canvas, &["title", "kind", "id"]).to_owned();
                    strip = strip.child(
                        Button::new(format!("canvas-{i}-{id}"))
                            .small()
                            .label(title)
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                if ws.visible_chat() == i {
                                    ws.open_chat_canvas(&id, w, cx)
                                }
                            })),
                    );
                }
                return frame
                    .child(panel.child("Canvases").child(strip))
                    .into_any_element();
            }
            let canvases_slot = usize::from(!d.canvases.is_empty());
            let receipt_start = d.cards(None).count() + canvases_slot;
            if anchor.is_none()
                && ix >= receipt_start
                && ix < receipt_start + p.connector_receipts.len()
            {
                return self.connector_receipt_card(
                    i,
                    &p.connector_receipts[ix - receipt_start],
                    cx,
                );
            }
            let names = ALL
                .into_iter()
                .filter(|k| p.failures.contains(k))
                .map(Kind::title)
                .collect::<Vec<_>>()
                .join(", ");
            if !names.is_empty() {
                panel = panel.child(format!("Couldn’t refresh {names}"))
            }
            return frame
                .child(
                    panel.children(p.error.clone()).child(
                        Button::new(("retry-cards", i))
                            .small()
                            .label("Refresh cards")
                            .disabled(p.busy || p.remaining != 0)
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.pages[i].proposals.error = None;
                                ws.sync_cards(i, w, cx)
                            })),
                    ),
                )
                .into_any_element();
        };
        let id = field(v, "id").to_owned();
        let key = format!("card-{i}-{kind:?}-{id}");
        if kind == Connector {
            return self.connector_proposal_card(i, v, anchor, cx);
        }
        if kind == Push {
            let mut panel = style::review_panel(style::BLUE)
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(activity::illustration("push"))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(field(v, "title").to_owned())
                                .child(
                                    div()
                                        .text_color(rgb(MUTED))
                                        .font_weight(FontWeight::NORMAL)
                                        .child(format!(
                                            "{} wants to push",
                                            push::actor(v, &d.meta)
                                        )),
                                ),
                        ),
                )
                .child(div().text_color(rgb(MUTED)).child(format!(
                    "{} · {}",
                    field(v, "repository"),
                    push::branches(v)
                )))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .justify_between()
                        .items_center()
                        .child(format!(
                            "{} · {} files",
                            push::short_sha(field(v, "head_sha")),
                            array(v, "files").len()
                        ))
                        .child(ViewChanges {
                            key: format!("{key}-changes"),
                            owner: cx.weak_entity(),
                        }),
                );
            let gate = &v["gate_report"];
            if let Some(reason) = p.expired_push(v) {
                panel = panel.child(div().text_color(rgb(style::ORANGE)).child(reason));
            } else if inspector::push_overridable(v) {
                let (color, message) = if inspector::gate_inconclusive(gate) {
                    (
                        style::ORANGE,
                        "Quality gates inconclusive. Review checks in Push review before proceeding.",
                    )
                } else {
                    (
                        style::RED,
                        "Quality gates failed. Review checks in Push review before overriding.",
                    )
                };
                panel = panel.child(div().text_color(rgb(color)).child(message));
            } else if !inspector::push_allowed(v) {
                panel = panel.child(
                    div()
                        .text_color(rgb(style::RED))
                        .child("Push blocked. Review quality gates in Push review."),
                );
            } else if gate["status"] == "skipped" {
                panel = panel.child(
                    div()
                        .text_color(rgb(style::ORANGE))
                        .child("Quality gates skipped"),
                );
            }
            if gate["workflows_modified"] == true {
                panel = panel.child(
                    div()
                        .text_color(rgb(style::ORANGE))
                        .child("GitHub Actions workflows can run when pushed."),
                );
            }
            panel = panel
                .child(
                    d.push_buttons(v, false, cx)
                        .border_t_1()
                        .border_color(rgb(style::LINE))
                        .pt_2(),
                )
                .child(div().text_color(rgb(MUTED)).child(push::effect(v)));
            if anchor.is_some() {
                return div().w_full().my_2().child(panel).into_any_element();
            }
            return frame
                .child(
                    div()
                        .w_full()
                        .max_w(px(self.hub.appearance.column()))
                        .child(panel),
                )
                .into_any_element();
        }
        let t = Ticket {
            kind,
            rows: vec![v.clone()],
        };
        let locked = p.busy || d.archived || p.failures.contains(&kind);
        let is_wisp = kind == Goal && wisp::is_draft(v);
        let has_preview = !matches!(kind, Mining | Learning);
        let expanded = has_preview && p.expanded.contains(&(kind, id.clone()));
        let needs_review = has_preview && !expanded && matches!(kind, Goal | Connector | Gate);
        let warn = kind == Skill && t.post(&p.chat, Approve, "").is_none();
        let (color, status) = review_status(&t, warn);
        let art = match kind {
            Skill | Mining => "skills",
            Vm => "install",
            Gate => "pull-request",
            Workflow => "workflow",
            Audio => "audio-render",
            Video => "video-render",
            Learning => "learning",
            Calendar => "calendar",
            Goal => "next-step",
            Persona | Character => "persona",
            Secret => "secret",
            Push => "push",
            Connector => "connector",
        };
        let headline = match kind {
            Skill if skill(v).is_curator_cleanup => "Remove this skill?",
            Skill => "Add this skill?",
            Calendar if v["kind"] == "delete_event" => "Delete this event?",
            Calendar => "Review calendar changes",
            Character => "Update this character?",
            Persona => "Review persona",
            Gate => "Review pull request checks",
            Goal if v["draft_contract"].is_object() => "Start this goal?",
            Secret => "Save a credential?",
            _ => kind.title(),
        };
        let color = if is_wisp && !locked {
            style::BLUE
        } else {
            color
        };
        let goal_editor = p.goal_editor.as_ref().filter(|e| e.source == t);
        let mut head = style::review_header(div().flex().items_center().flex_wrap(), color)
            .child(if is_wisp {
                let art = match goal_editor {
                    Some(editor) => editor.artwork.as_deref(),
                    None => v["draft_contract"]["character_svg"].as_str(),
                };
                character::wisp(ix, art, "", 46.)
            } else {
                activity::illustration(art).into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(100.))
                    .when(is_wisp, |v| {
                        v.child(
                            div()
                                .text_xs()
                                .text_color(rgb(style::BLUE))
                                .child("Background task draft"),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                if v["draft_contract"]["updates_goal_id"].is_string() {
                                    "Background task changes"
                                } else if is_wisp {
                                    field(&v["draft_contract"], "title")
                                } else {
                                    headline
                                }
                                .to_owned(),
                            ),
                    )
                    .when(!is_wisp, |h| {
                        h.child(
                            div()
                                .mt(px(2.))
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(summary(&t)),
                        )
                    }),
            );
        if kind == Character {
            let mut persona = v["target_persona"].clone();
            if !persona.is_object() {
                persona = serde_json::json!({})
            }
            persona["character_svg"] = v["character_svg"].clone();
            head = head.child(character::sized_portrait(
                ix,
                field(&persona, "name"),
                &persona,
                vesper_client_scenes::character::ScCharacterState::Idle,
                72.,
            ));
        }
        if !is_wisp || locked {
            head = head.child(style::review_status(status, color));
        }
        if kind == Goal {
            let goal = id.clone();
            let chat = p.chat.clone();
            head = head.child(
                Button::new(format!("hide-{key}"))
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .debug_selector(|| "hide-goal".into())
                    .tooltip("Hide goal from chat")
                    .accessibility_label("Hide goal from chat")
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let d = &mut ws.pages[i];
                        if d.existing.as_ref() == Some(&chat) && d.proposals.chat == chat {
                            d.proposals.hide_goal(&goal);
                            d.scroll.invalidate();
                            cx.notify();
                        }
                    })),
            );
        }
        let card = style::review_panel(color)
            .max_w(px(self.hub.appearance.column()))
            .child(head);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .w_full()
            .border_t_1()
            .border_color(rgb(style::LINE))
            .p(px(15.));
        if locked {
            panel = panel.child(div().text_xs().text_color(rgb(MUTED)).child(if d.archived {
                "Archived chat · review only"
            } else if p.busy {
                "Saving decision…"
            } else {
                "Refresh to verify the latest request before deciding."
            }));
        }
        for k in [
            "description",
            "rationale",
            "reason",
            "evidence_summary",
            "diff_summary",
            "error",
            "progress",
            "custom_instructions",
        ] {
            if (!is_wisp || expanded || k == "error") && !field(v, k).is_empty() {
                panel = panel.child(field(v, k).to_owned())
            }
        }
        if kind == Skill {
            let s = skill(v);
            if v["max_skills"].is_number() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(if s.hits_capacity {
                            style::ORANGE
                        } else {
                            MUTED
                        }))
                        .child(format!(
                            "{} / {} skills{}",
                            v["resolved_skill_count"],
                            v["max_skills"],
                            if s.hits_capacity {
                                " · Adding may truncate the active set"
                            } else {
                                ""
                            }
                        )),
                )
            }
            if warn {
                panel = panel.child(div().text_color(rgb(style::RED)).child(format!(
                    "Approval locked by skill checks. {}",
                    lines(v, "guard_findings")
                )))
            }
        }
        if kind == Vm {
            for note in array(v, "boundary_notes").iter().filter_map(Value::as_str) {
                panel = panel.child(div().text_color(rgb(style::ORANGE)).child(note.to_owned()))
            }
            let stage = first(&v["progress"], &["message", "stage", "error"]);
            if !stage.is_empty() {
                panel = panel.child(stage.to_owned())
            }
        }
        if is_wisp {
            panel = panel.child(wisp::details(
                &v["draft_contract"],
                expanded,
                goal_editor.is_some(),
                self.interface_scale > 1.2,
            ));
        }
        if kind == Goal && (!is_wisp || expanded) {
            let contract = if v["draft_contract"].is_object() {
                &v["draft_contract"]
            } else {
                v
            };
            for c in array(contract, "criteria") {
                let met = c["status"] == "met";
                panel = panel.child(
                    div()
                        .text_color(rgb(if met { style::GREEN } else { TEXT }))
                        .child(format!(
                            "{} {}",
                            if met { "✓" } else { "○" },
                            field(c, "text")
                        )),
                )
            }
            for text in [
                field(v, "pause_summary"),
                first(
                    &v["iteration"],
                    &["verdict_summary", "summary", "next_brief"],
                ),
            ] {
                if !text.is_empty() {
                    panel = panel.child(text.to_owned())
                }
            }

            if !array(v, "rationale_bullets").is_empty() {
                panel = panel.child(lines(v, "rationale_bullets"))
            }
        }
        if kind == Workflow {
            for step in array(v, "steps") {
                panel = panel.child(format!(
                    "{}   {}",
                    field(step, "node_id"),
                    field(step, "state")
                ))
            }
            if gate(v).is_some_and(|(_, ok, _)| !ok) {
                panel = panel.child("Required check failed. Approval is locked.")
            }
        }
        if kind == Calendar
            && let Some(event) = payload(v).as_object()
        {
            if let (Some(lat), Some(lng)) = (
                event.get("location_lat").and_then(Value::as_f64),
                event.get("location_lng").and_then(Value::as_f64),
            ) && lat.abs() <= 90.
                && lng.abs() <= 180.
            {
                panel = panel.child(rich::event_map(lat, lng)).child(
                    Button::new(format!("map-{key}"))
                        .small()
                        .label("Open in Apple Maps ↗")
                        .on_click(move |_, _, cx| {
                            cx.open_url(&format!("https://maps.apple.com/?ll={lat},{lng}&q=Event"))
                        }),
                )
            }
            for (name, value) in event {
                if matches!(
                    name.as_str(),
                    "event_id"
                        | "reminder_id"
                        | "calendar_id"
                        | "list_id"
                        | "start_at"
                        | "end_at"
                        | "due_at"
                        | "timezone"
                        | "all_day"
                        | "calendar_name"
                        | "list_name"
                        | "location"
                ) {
                    continue;
                }
                if matches!(name.as_str(), "summary" | "title")
                    && value.as_str() == Some(first(payload(v), &["summary", "title"]))
                {
                    continue;
                }
                if value.is_null() {
                    continue;
                }
                let text = value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string());
                panel = panel.child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(117.))
                                .flex_none()
                                .text_color(rgb(MUTED))
                                .child(name.replace('_', " ")),
                        )
                        .child(div().flex_1().min_w_0().child(text)),
                );
            }
        }
        if expanded && !is_wisp {
            let (body, lang) = if kind == Skill {
                (field(v, "body").to_owned(), "markdown")
            } else {
                (serde_json::to_string_pretty(v).unwrap_or_default(), "json")
            };
            panel = panel.child(rich::source_code(format!("{key}-source"), &body, lang))
        }
        let editing = p.input.as_ref().filter(|(ticket, _)| ticket == &t);
        if let Some((_, input)) = editing {
            panel = panel.child(Input::new(input))
        }
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(rgb(style::LINE));
        if needs_review && !is_wisp {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Review details before approving."),
            );
        }
        if kind == Goal
            && v["draft_contract"].is_object()
            && v["draft_contract"]["updates_goal_id"].is_null()
        {
            let target = t.clone();
            let editing = goal_editor.is_some();
            if let Some(editor) = goal_editor {
                if is_wisp {
                    panel = panel.child(wisp::art_controls(i, &key, editor, locked, cx));
                }
                panel = panel.child(editor.render(locked, self, cx));
            }
            bar = bar.child(
                Button::new(format!("{key}-edit"))
                    .small()
                    .disabled(locked)
                    .label(if editing {
                        "Discard edits"
                    } else if is_wisp {
                        "Edit"
                    } else if v["mode"] == "contract" {
                        "Edit goal"
                    } else {
                        "Set up goal"
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        if !ws.card_allowed(i, &target) {
                            return;
                        }
                        let d = &mut ws.pages[i];
                        d.proposals.goal_editor = if editing {
                            None
                        } else {
                            d.proposals
                                .expanded
                                .insert((Goal, field(target.data(), "id").to_owned()));
                            Some(goal::Editor::new(target.clone(), w, cx))
                        };
                        d.scroll.invalidate();
                        cx.notify()
                    })),
            );
        }
        if kind == Vm && settled_receipt(v) {
            let receipt = id.clone();
            bar = bar.child(Button::new(format!("{key}-dismiss")).small().ghost()
                .label("Dismiss receipt")
                .on_click(cx.listener(move |ws, _, _, cx| {
                    use vesper_client_workbenches::engineering::tools::vm_deps::adding_dismissed_receipt_id;
                    let ids = &mut ws.desktop.dismissed_receipts;
                    *ids = adding_dismissed_receipt_id(&receipt, ids, 500);
                    for d in &mut ws.pages {
                        if d.proposals.hide_receipts(ids) {
                            d.proposals.place(&d.meta, d.more);
                            d.scroll.invalidate();
                        }
                    }
                    cx.notify()
                })));
        }
        if kind == Learning && valid(&id) {
            let state = field(v, "state");
            panel = panel.children(learning_progress(state));
            let href = format!("/learn/{id}");
            let open = Button::new(format!("{key}-learn"));
            #[cfg(all(test, feature = "snapshots"))]
            let open = open.debug_selector(|| "Learning-learn".into());
            bar = bar.child(
                open.small()
                    .when(matches!(state, "outline_ready" | "ready"), |b| b.primary())
                    .label(if state == "outline_ready" {
                        "Review outline"
                    } else {
                        "Open in Learn"
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| ws.hub_open(&href, w, cx))),
            );
        }
        if has_preview && !(is_wisp && goal_editor.is_some()) {
            let preview = Button::new(format!("{key}-preview"));
            #[cfg(all(test, feature = "snapshots"))]
            let preview = preview.debug_selector(move || format!("{kind:?}-details"));
            bar = bar.child(
                preview
                    .small()
                    .when(is_wisp && !expanded, |b| b.primary())
                    .when(!is_wisp || expanded, |b| b.ghost())
                    .label(match (kind, expanded) {
                        (Skill, false) => "Preview SKILL.md",
                        (Skill, true) => "Hide SKILL.md",
                        (Goal, false) if is_wisp => "Review task",
                        (_, true) => "Less",
                        _ => "Details",
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        let d = &mut ws.pages[i];
                        let k = (kind, id.clone());
                        if !d.proposals.expanded.remove(&k) {
                            d.proposals.expanded.insert(k);
                        }
                        d.scroll.invalidate();
                        cx.notify()
                    })),
            );
        }
        if editing.is_some() {
            bar = bar.child(
                Button::new(format!("{key}-cancel"))
                    .ghost()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.pages[i].proposals.input = None;
                        ws.pages[i].scroll.invalidate();
                        cx.notify()
                    })),
            )
        }
        if matches!(kind, Audio | Video) {
            let total = v["frames_total"].as_u64().unwrap_or(0);
            let progress = if total > 0 {
                Some(format!("{} / {total} frames", v["frames_done"]))
            } else {
                v["percent"].as_u64().map(|n| format!("{n}%"))
            };
            if v["state"] == "running" {
                panel = panel.children(progress);
            }
            #[cfg(target_os = "macos")]
            if v["state"] == "done" {
                let chat = p.chat.clone();
                let media_id = field(v, "id").to_owned();
                bar = bar.child(
                    Button::new(format!("{key}-play"))
                        .small()
                        .primary()
                        .label(if kind == Video {
                            "Play video"
                        } else {
                            "Listen"
                        })
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.play_chat_media(
                                chat.clone(),
                                media_id.clone(),
                                kind == Video,
                                w,
                                cx,
                            );
                        })),
                );
            }
        }
        if matches!(kind, Audio | Video)
            && let Some(item) = v["library_item_id"].as_str().filter(|s| valid(s))
        {
            let href = format!("/library/{item}");
            bar = bar.child(
                Button::new(format!("{key}-library"))
                    .ghost()
                    .small()
                    .label("Open in Library")
                    .on_click(cx.listener(move |ws, _, w, cx| ws.hub_open(&href, w, cx))),
            );
        }
        if kind == Calendar && calendar_unresolved(v) {
            bar = bar.child(
                Button::new(format!("refresh-{key}"))
                    .small()
                    .label("Refresh target")
                    .disabled(locked)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.read_cards(i, [Calendar].into_iter().collect(), w, cx)
                    })),
            );
        }
        let mut choices = actions(&t)
            .into_iter()
            .map(|a| (t.clone(), a))
            .collect::<Vec<_>>();
        if kind == Calendar
            && let Some(rows) = p.rows.get(&Calendar)
            && rows.len() > 1
            && rows.last() == Some(v)
        {
            choices.push((
                Ticket {
                    kind,
                    rows: rows.clone(),
                },
                Batch,
            ))
        }
        choices
            .sort_by_key(|(_, a)| matches!(a, Approve | WorkflowChoice("approve") | Scope("once")));
        for (ticket, action) in choices {
            if is_wisp && !expanded && matches!(action, Approve | Reject) {
                continue;
            }
            if kind == Goal && action == Approve && v["mode"] != "contract" && goal_editor.is_none()
            {
                continue;
            }
            let possible = (goal_editor.is_some() && action == Approve)
                || ticket.post(&p.chat, action, "input").is_some();
            if !possible && !(warn && action == Approve) {
                continue;
            }
            let text = if action == Approve && t.needs_secret() && editing.is_none() {
                "Enter secret".into()
            } else {
                label(&ticket, action)
            };
            let primary = matches!(action, Approve | WorkflowChoice("approve") | Scope("once"));
            let danger =
                matches!(action, Reject | WorkflowChoice("reject")) || style::destructive(&text);
            let button = Button::new(format!("{key}-{action:?}"));
            #[cfg(all(test, feature = "snapshots"))]
            let button = button.debug_selector(move || format!("{kind:?}-{action:?}"));
            bar = bar.child(
                button
                    .small()
                    .label(text)
                    .when(primary && !danger, |b| b.primary())
                    .when(danger, |b| {
                        b.ghost()
                            .bg(rgb(style::NEGATIVE))
                            .border_1()
                            .border_color(rgb(style::RED).opacity(0.35))
                            .text_color(rgb(style::RED))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!primary && !danger, |b| b.ghost())
                    .disabled(
                        locked
                            || !possible
                            || (needs_review && matches!(action, Approve | AlwaysPush)),
                    )
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.decide_card(i, ticket.clone(), action, w, cx)
                    })),
            );
        }
        frame.child(card.child(panel.child(bar))).into_any_element()
    }
}

#[core::prelude::v1::test]
fn calendar_review_distinguishes_same_title_and_preserves_all_day_date() {
    let mut event = serde_json::json!({"kind":"create_event","payload":{"title":"Review","start_at":"2026-12-16T00:00:00Z","all_day":true,"calendar_name":"Work","location":"Studio"}});
    let work = calendar_summary(&event);
    for text in ["Review", "2026-12-16", "all day", "Work", "Studio"] {
        assert!(work.contains(text));
    }
    event["payload"]["calendar_name"] = serde_json::json!("Home");
    assert_ne!(calendar_summary(&event), work);
}

#[core::prelude::v1::test]
fn review_status_is_explicit_even_without_color() {
    for (kind, state, expected) in [
        (Push, "pending", (style::ORANGE, "Needs you")),
        (Vm, "installed", (style::GREEN, "Installed")),
        (Vm, "denied", (style::RED, "Denied")),
        (Video, "running", (style::BLUE, "Running")),
        (Mining, "queued", (MUTED, "Queued")),
    ] {
        let ticket = Ticket {
            kind,
            rows: vec![serde_json::json!({"state":state,"id":"request"})],
        };
        assert_eq!(review_status(&ticket, false), expected);
        assert_eq!(review_status(&ticket, true), (style::RED, "Blocked"));
    }
}

#[core::prelude::v1::test]
fn learning_card_says_where_the_build_is() {
    for (state, badge, progress) in [
        ("scoping", (style::BLUE, "Building"), true),
        ("outline_ready", (style::ORANGE, "Needs you"), true),
        ("authoring", (style::BLUE, "Building"), true),
        ("ready", (style::GREEN, "Ready"), true),
        ("stopped", (MUTED, "Stopped"), true),
        ("failed", (style::RED, "Failed"), false),
    ] {
        let t = Ticket {
            kind: Learning,
            rows: vec![
                serde_json::json!({"id":"m","state":state,"topic":"Spaced repetition",
                "level":"new","minutes_budget":15}),
            ],
        };
        assert_eq!(review_status(&t, false), badge, "{state}");
        assert_eq!(learning_progress(state).is_some(), progress, "{state}");
        assert_eq!(summary(&t), "Spaced repetition · New to it · 15 min");
        assert!(actions(&t).is_empty());
    }
}

#[core::prelude::v1::test]
fn all_day_calendar_dates_are_civil_and_end_exclusive() {
    for (zone, start, end) in [
        (
            "America/Los_Angeles",
            "2026-03-08T08:00:00Z",
            "2026-03-10T07:00:00Z",
        ),
        (
            "Pacific/Auckland",
            "2026-03-07T11:00:00Z",
            "2026-03-09T11:00:00Z",
        ),
    ] {
        let (a, b) = all_day_dates(
            &serde_json::json!({"all_day":true,"timezone":zone,"start_at":start,"end_at":end}),
        )
        .unwrap();
        assert_eq!(a.to_string(), "2026-03-08");
        assert_eq!(b.to_string(), "2026-03-09");
    }
}
