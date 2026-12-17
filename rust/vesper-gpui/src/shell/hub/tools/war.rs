use super::*;

pub(super) struct Room {
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    context: Entity<TextareaState>,
    model: Entity<InputState>,
    links: Entity<InputState>,
    repo: Entity<InputState>,
    temporary: Vec<Value>,
    section: usize,
    tab: usize,
    pub(super) session: String,
    chosen: Vec<String>,
}
pub(super) fn active(v: &Value) -> bool {
    matches!(
        field(v, "status"),
        "queued" | "blind_running" | "red_team_running" | "synthesizing"
    )
}
impl Room {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            title: input("What decision do you need to make?", w, cx),
            prompt: cx.new(|cx| TextareaState::new(w, cx).rows(4)),
            context: cx.new(|cx| TextareaState::new(w, cx).rows(2)),
            model: input("Default model", w, cx),
            links: input("Knowledge paths, comma separated", w, cx),
            repo: input("Repository URL", w, cx),
            temporary: vec![],
            chosen: vec![],
            section: 0,
            tab: 0,
            session: String::new(),
        }
    }
    fn panel(&self, cx: &App) -> Result<Value, String> {
        let title = self.title.read(cx).value();
        let prompt = self.prompt.read(cx).value();
        Ok(json!({
            "title":required(&title)?,
            "prompt":required(&prompt)?,
            "context_summary":self.context.read(cx).value().to_string(),
            "persona_ids":self.chosen,
            "ephemeral_personas":self.temporary,
            "repo_url":self.repo.read(cx).value().to_string(),
            "linked_paths":parts(&self.links.read(cx).value()),
            "default_model":self.model.read(cx).value().to_string(),
            "auto_run":true
        }))
    }

    pub(super) fn open(&mut self, id: &str) {
        self.section = 0;
        if self.session != id {
            self.tab = 0;
        }
        self.session = id.into()
    }
    pub(super) fn keys(&self) -> Keys {
        let mut keys = vec![("Sessions", "war-room/sessions".into())];
        match self.section {
            1 => keys.push(("Ledger", "war-room/decisions".into())),
            2 => keys.push(("Due", "war-room/decisions/due".into())),
            3 => keys.push(("Calibration", "war-room/calibration".into())),
            _ if self.session.is_empty() => keys.push(("Personas", "personas".into())),
            _ => keys.push(("Session", format!("war-room/sessions/{}", self.session))),
        }
        keys
    }
}
impl Workspace {
    pub(super) fn war_written(&mut self, path: &str, v: &Value, w: &mut Window, cx: &mut Cx) {
        let r = &mut self.hub.tools.room;
        if path == "war-room/suggest-panel" {
            r.temporary = array(v, "personas")
                .iter()
                .take(6usize.saturating_sub(r.chosen.len()))
                .cloned()
                .collect();
            return;
        }
        if valid(field(&v["session"], "id")) {
            if path == "war-room/sessions" {
                *r = Room::new(w, cx)
            }
            r.open(field(&v["session"], "id"));
            r.chosen.clear()
        } else if path.ends_with("/commit") || path == "war-room/decisions" {
            r.section = 1;
            r.session.clear()
        } else if path.starts_with("war-room/sessions/") && v.is_null() {
            r.open("")
        }
    }
    pub(super) fn war_side(&self, cx: &Cx) -> Div {
        let r = &self.hub.tools.room;
        let mut d = stack().gap_1().child(sidebar_group("War Room"));
        for (i, text) in [
            "Sessions",
            "Decision ledger",
            "Due for review",
            "Calibration",
        ]
        .into_iter()
        .enumerate()
        {
            d = d.child(
                side_item(("section", i), text, r.section == i && r.session.is_empty())
                    .icon(hig::icon(
                        [
                            Glyph::MessageSquare,
                            Glyph::FileText,
                            Glyph::Clock,
                            Glyph::Activity,
                        ][i],
                        MUTED,
                        16.,
                    ))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let r = &mut s.hub.tools.room;
                        r.session.clear();
                        r.section = i;
                        s.choose_tool(Route::War, w, cx)
                    })),
            )
        }
        d.child(sidebar_group("Recent sessions"))
            .children(
                self.hub
                    .rows("Sessions", "sessions")
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let id = string(v, "id");
                        side_item(("session", i), string(v, "title"), id == r.session)
                            .icon(hig::icon(Glyph::MessageSquare, MUTED, 16.))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.hub_open(&format!("/war-room/{id}"), w, cx)
                            }))
                    }),
            )
            .child(link("new-session", "+ New session…", cx, |s, w, cx| {
                s.hub.tools.room.open("");
                s.choose_tool(Route::War, w, cx)
            }))
    }
    fn launcher(&self, cx: &Cx) -> Div {
        let room = &self.hub.tools.room;
        let chosen = &room.chosen;
        let count = chosen.len() + room.temporary.len();
        let mut people = row().flex_wrap();
        for (i, v) in self.hub.rows("Personas", "personas").iter().enumerate() {
            let id = string(v, "id");
            let selected = chosen.contains(&id);
            people = people.child(
                tab(
                    ("member", i),
                    format!("{}{}", if selected { "✓ " } else { "" }, field(v, "name")),
                    selected,
                )
                .disabled(!selected && count >= 6)
                .on_click(cx.listener(move |s, _, _, cx| {
                    let ids = &mut s.hub.tools.room.chosen;
                    if ids.contains(&id) {
                        ids.retain(|v| *v != id)
                    } else if ids.len() < 6 {
                        ids.push(id.clone())
                    }
                    cx.notify()
                })),
            )
        }
        for (i, persona) in room.temporary.iter().enumerate() {
            let guest = persona.clone();
            people = people
                .child(link(
                    ("edit-guest", i),
                    format!("Edit {}", field(persona, "name")),
                    cx,
                    move |s, w, cx| {
                        s.form(
                            "Temporary panelist",
                            "Apply",
                            vec![
                                item("Name", field(&guest, "name")),
                                item("Role", field(&guest, "role")),
                                area("Instructions", field(&guest, "instructions")),
                            ],
                            w,
                            cx,
                            move |s, f, _, _| {
                                let person = s
                                    .hub
                                    .tools
                                    .room
                                    .temporary
                                    .get_mut(i)
                                    .ok_or("Panel changed.")?;
                                let name = required(&f["Name"])?;
                                let instructions = required(&f["Instructions"])?;
                                person["name"] = json!(name);
                                person["role"] = json!(f["Role"]);
                                person["instructions"] = json!(instructions);
                                Ok(())
                            },
                        )
                    },
                ))
                .child(link(("guest", i), "Remove", cx, move |s, _, _| {
                    s.hub.tools.room.temporary.remove(i);
                }));
        }
        let suggest = link("suggest", "Generate panel…", cx, |s,w,cx| {
            let max = 6usize.saturating_sub(s.hub.tools.room.chosen.len());
            let fields = vec![item("Panel preset","auto"),item("Guest count",max.min(4).to_string())];
            s.form("Replace temporary panelists", "Generate", fields, w, cx, |s,f,w,cx| {
                let room = &s.hub.tools.room;
                let v = room.panel(cx)?;
                let count = number(&f["Guest count"], 2, 6 - room.chosen.len() as i64)?;
                let mut data = json!({
                    "title": v["title"], "prompt": v["prompt"], "context_summary": v["context_summary"],
                    "count": count, "model": v["default_model"]
                });
                if f["Panel preset"] != "auto" {
                    data["preset"] = json!(f["Panel preset"])
                }
                s.hub_write(Method::POST, "war-room/suggest-panel".into(), Some(data), w, cx);
                Ok(())
            })
        }).disabled(chosen.len()>4);
        let guest = link("guest", "Add guest…", cx, |s, w, cx| {
            s.form(
                "Temporary panelist",
                "Add",
                vec![item("Name", ""), item("Role", ""), area("Instructions", "")],
                w,
                cx,
                |s, f, _, _| {
                    s.hub.tools.room.temporary.push(json!({
                        "name":required(&f["Name"])?,
                        "role":f["Role"],
                        "instructions":required(&f["Instructions"])?
                    }));
                    Ok(())
                },
            )
        })
        .disabled(count >= 6);
        let launch = link("new-room", "Launch Blind War Room", cx, |s, w, cx| match s
            .hub
            .tools
            .room
            .panel(cx)
        {
            Ok(data) => s.hub_write(Method::POST, "war-room/sessions".into(), Some(data), w, cx),
            Err(_) => s.hub.notice = Some("Enter a title and decision prompt first.".into()),
        })
        .primary()
        .disabled(!(2..=6).contains(&count) || self.hub.busy);
        let mut d = stack()
            .child(heading("Launch a Blind War Room"))
            .child(muted(
                "Compare independent perspectives and record a decision for review.",
            ))
            .child(
                card()
                    .gap_3()
                    .child(label("Decision title"))
                    .child(Input::new(&room.title))
                    .child(label("Decision prompt"))
                    .child(Textarea::new(&room.prompt))
                    .child(label("Context & constraints"))
                    .child(Textarea::new(&room.context))
                    .child(
                        row()
                            .child(div().flex_1().child(Input::new(&room.links)))
                            .child(div().flex_1().child(Input::new(&room.repo))),
                    )
                    .child(
                        row()
                            .child(label("Default model").flex_1())
                            .child(div().w(px(218.)).child(Input::new(&room.model))),
                    )
                    .child(label(format!("Panel · {count}/6")))
                    .child(people)
                    .child(
                        row()
                            .flex_wrap()
                            .child(suggest)
                            .child(guest)
                            .child(div().flex_1())
                            .child(launch),
                    ),
            );
        for (i, v) in self.hub.rows("Sessions", "sessions").iter().enumerate() {
            let path = format!("/war-room/{}", field(v, "id"));
            d = d.child(
                card()
                    .child(
                        row()
                            .child(label(string(v, "title")).flex_1())
                            .child(status(field(v, "status")))
                            .child(link(("open-session", i), "Open", cx, move |s, w, cx| {
                                s.hub_open(&path, w, cx)
                            })),
                    )
                    .child(muted(string(v, "prompt")).truncate()),
            )
        }
        d
    }
    pub(super) fn decision(&mut self, v: Value, w: &mut Window, cx: &mut Cx) {
        let id = string(&v, "id");
        let syn = &v["synthesis"];
        let pct = n(syn, "recommended_confidence_pct");
        let mut fields = vec![
            item("Title", field(&v, "title")),
            area("Decision", field(syn, "summary_markdown")),
            item("Chosen option", field(syn, "recommended_bet")),
            item(
                "Confidence %",
                if pct == 0 {
                    "70".to_owned()
                } else {
                    pct.to_string()
                },
            ),
            area(
                "Kill criteria",
                lines(syn, "suggested_kill_criteria").join("\n"),
            ),
            area(
                "Dissent",
                array(syn, "dissent_register")
                    .iter()
                    .map(|d| string(d, "objection"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            item("Review in days", "90"),
        ];
        fields.push(area("Alternatives · one per line", ""));
        self.form(
            "Commit decision",
            "Commit",
            fields,
            w,
            cx,
            move |s, f, w, cx| {
                let path = if id.is_empty() {
                    "war-room/decisions".into()
                } else {
                    format!("war-room/sessions/{id}/commit")
                };
                let alternatives = f["Alternatives · one per line"]
                    .lines()
                    .filter(|s| !s.is_empty())
                    .map(|s| json!({"option":s}))
                    .collect::<Vec<_>>();
                let data = json!({
                    "title":required(&f["Title"])?,
                    "decision_summary":required(&f["Decision"])?,
                    "chosen_option":f["Chosen option"],
                    "confidence_pct":number(&f["Confidence %"],1,99)?,
                    "kill_criteria":f["Kill criteria"],
                    "dissent_summary":f["Dissent"],
                    "review_interval_days":number(&f["Review in days"],1,3650)?,
                    "alternatives":alternatives
                });
                s.hub_write(Method::POST, path, Some(data), w, cx);
                Ok(())
            },
        )
    }
    fn deliberation(&self, v: &Value, cx: &Cx) -> Div {
        let session = &v["session"];
        let key = string(session, "id");
        if key != self.hub.tools.room.session {
            return stack().child(muted("Waiting for session details…"));
        }
        let tab = self.hub.tools.room.tab;
        let mut actions = row().flex_wrap();
        let syn = &session["synthesis"];
        for (phase, title) in [
            ("all", "Rerun…"),
            ("blind", "Blind round"),
            ("red_team", "Red team"),
            ("synthesize", "Synthesize"),
        ] {
            if phase != "all" && tab != 3 {
                continue;
            }
            let path = format!("war-room/sessions/{key}/run");
            let name = string(session, "title");
            actions = actions.child(
                link(phase, title, cx, move |s, _, cx| {
                    s.ask(
                        format!("Start {title} for “{name}”?"),
                        Method::POST,
                        path.clone(),
                        Some(json!({"phase":phase})),
                        cx,
                    )
                })
                .disabled(active(session)),
            )
        }
        let data = session.clone();
        if syn.is_object() && !active(session) {
            actions = actions.child(
                link("commit", "Review decision…", cx, move |s, w, cx| {
                    s.decision(data.clone(), w, cx)
                })
                .primary(),
            )
        }
        let blind = array(v, "blind_entries");
        let red = array(v, "red_team_entries");
        let mut tabs = strip();
        for (i, caption) in [
            "Synthesis".into(),
            format!("Responses   {}", blind.len()),
            format!("Red team   {}", red.len()),
            "Context".into(),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                strip_tab(("war-tab", i), caption, tab == i).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.hub.tools.room.tab = i;
                        cx.notify()
                    },
                )),
            );
        }
        let mut d = stack()
            .gap_4()
            .child(
                row()
                    .flex_wrap()
                    .child(
                        title_text(string(session, "title"))
                            .min_w(px(200.))
                            .flex_1(),
                    )
                    .child(actions),
            )
            .child(meta(format!(
                "{}   ·   {} response{}   ·   {} red team review{}",
                if session["status"] == "ready" {
                    "Synthesis ready".to_owned()
                } else {
                    field(session, "status").replace('_', " ")
                },
                blind.len(),
                if blind.len() == 1 { "" } else { "s" },
                red.len(),
                if red.len() == 1 { "" } else { "s" }
            )))
            .child(tabs);
        if !field(session, "error_message").is_empty() {
            d = d.child(meta(string(session, "error_message")).text_color(rgb(RED)))
        }
        if tab == 0 {
            if !syn.is_object() {
                return d.child(meta(if active(session) {
                    "Panel in progress…"
                } else {
                    "No synthesis yet. Review the responses or run synthesis from Context."
                }));
            }
            let mut brief = stack()
                .gap_4()
                .text_size(rems(15. / 16.))
                .child(section_title("Recommendation"))
                .child(title_text(string(syn, "recommended_bet")))
                .child(div().child(string(syn, "summary_markdown")));
            let points = lines(syn, "consensus_points");
            if !points.is_empty() {
                brief = brief
                    .child(rule())
                    .child(
                        row()
                            .child(hig::icon(Glyph::Check, GREEN, 18.))
                            .child(section_title("Common ground")),
                    )
                    .children(points.into_iter().map(|s| div().child(s)));
            }
            let objections = array(syn, "dissent_register");
            if !objections.is_empty() {
                brief = brief.child(rule()).child(
                    row()
                        .child(hig::icon(Glyph::CircleAlert, GOLD, 18.))
                        .child(section_title("Dissent"))
                        .child(meta(objections.len().to_string()).text_color(rgb(GOLD))),
                );
                for entry in objections {
                    brief = brief
                        .child(div().child(string(entry, "objection")))
                        .when(!field(entry, "key_risk").is_empty(), |v| {
                            v.child(meta(string(entry, "key_risk")))
                        });
                }
                brief = brief.child(
                    link("read-positions", "Read responses  ›", cx, |s, _, _| {
                        s.hub.tools.room.tab = 1
                    })
                    .text_color(rgb(BLUE)),
                );
            }
            let risks = red
                .iter()
                .flat_map(|r| lines(r, "risks"))
                .collect::<Vec<_>>();
            if !risks.is_empty() {
                brief = brief
                    .child(rule())
                    .child(section_title("Open risks"))
                    .children(risks.into_iter().map(|r| div().child(r)))
            }
            for t in array(syn, "tradeoff_matrix") {
                brief = brief
                    .child(rule())
                    .child(label(string(t, "option")))
                    .child(meta(format!(
                        "+ {}   /   − {}",
                        field(t, "upside"),
                        field(t, "downside")
                    )));
            }
            let mut evidence = inspector().child(section_title("Evidence"));
            for path in lines(session, "linked_paths") {
                evidence = evidence.child(meta(path).text_color(rgb(BLUE)))
            }
            if !field(session, "context_summary").is_empty() {
                evidence = evidence.child(div().child(string(session, "context_summary")))
            }
            for (i, r) in red.iter().enumerate() {
                let summary = string(r, "summary");
                let text = string(r, "body_markdown");
                evidence = evidence.child(rule()).child(div().child(summary)).child(
                    link(
                        ("war-evidence", i),
                        format!("Read red team review {}  ›", i + 1),
                        cx,
                        move |s, w, cx| s.result_sheet("Red team review", &text, w, cx),
                    )
                    .text_color(rgb(BLUE)),
                );
            }
            if red.is_empty()
                && lines(session, "linked_paths").is_empty()
                && field(session, "context_summary").is_empty()
            {
                evidence = evidence.child(meta("No linked sources or red team reviews."));
            }
            evidence = evidence
                .child(rule())
                .child(section_title("Confidence"))
                .child(label(
                    syn["recommended_confidence_pct"].as_i64().map_or_else(
                        || "Unavailable".into(),
                        |n| format!("{n}%   ·   Panel estimate"),
                    ),
                ))
                .child(
                    link("calibration", "View past forecasts  ›", cx, |s, w, cx| {
                        s.hub.tools.room.section = 3;
                        s.hub.tools.room.session.clear();
                        s.choose_tool(Route::War, w, cx)
                    })
                    .text_color(rgb(BLUE)),
                );
            return d.child(if self.roomy(cx) {
                row()
                    .items_start()
                    .gap_5()
                    .child(brief.flex_1())
                    .child(evidence.w(px(315.)).flex_none())
            } else {
                stack().gap_4().child(brief).child(evidence)
            });
        }
        for (k, title) in [
            ("blind_entries", "Blind responses"),
            ("red_team_entries", "Red team"),
        ] {
            if tab != if k == "blind_entries" { 1 } else { 2 } {
                continue;
            }
            let entries = array(v, k);
            if entries.is_empty() {
                return d.child(meta("No responses in this round yet."));
            }
            d = d.child(section_title(title));
            for (index, e) in entries.iter().enumerate() {
                let mut c = card()
                    .child(
                        row()
                            .child(
                                label(if k == "blind_entries" {
                                    format!("Response {}", index + 1)
                                } else {
                                    string(e, "persona_name")
                                })
                                .flex_1(),
                            )
                            .child(status(field(e, "stance")))
                            .child(chip(format!("{}%", n(e, "confidence_pct")), BLUE)),
                    )
                    .child(label(string(e, "summary")))
                    .child(div().child(string(e, "body_markdown")));
                for tag in ["assumptions", "risks"] {
                    for t in lines(e, tag) {
                        c = c.child(muted(format!("{tag} · {t}")))
                    }
                }
                d = d.child(c)
            }
        }
        if tab != 3 {
            return d;
        }
        d = d
            .child(section_title("Question"))
            .child(div().child(string(session, "prompt")))
            .child(meta(string(session, "context_summary")))
            .children(lines(session, "linked_paths").into_iter().map(meta));
        let title = string(session, "title");
        for entry in array(v, "linked_decisions") {
            d = d.child(label(format!("Decision · {}", field(entry, "title"))))
        }
        d.child(
            link("delete-room", "Delete session…", cx, move |s, _, cx| {
                s.ask(
                    format!("Delete “{title}” and its responses?"),
                    Method::DELETE,
                    format!("war-room/sessions/{key}"),
                    None,
                    cx,
                )
            })
            .disabled(active(session))
            .text_color(rgb(RED)),
        )
    }
    fn ledger(&self, due: bool, cx: &Cx) -> Div {
        let list = self
            .hub
            .rows(if due { "Due" } else { "Ledger" }, "decisions");
        let mut d = stack().child(
            row()
                .child(heading(if due {
                    "Due for review"
                } else {
                    "Decision ledger"
                }))
                .child(link("new-decision", "+ Decision", cx, |s, w, cx| {
                    s.decision(Value::Null, w, cx)
                })),
        );
        for (i, e) in list.iter().enumerate() {
            let mut c = card()
                .child(
                    row()
                        .child(label(string(e, "title")).flex_1())
                        .child(status(field(e, "status")))
                        .child(chip(format!("{}%", n(e, "confidence_pct")), BLUE)),
                )
                .child(div().child(string(e, "decision_summary")))
                .child(muted(format!(
                    "{}    ·    Review {}",
                    field(e, "chosen_option"),
                    field(e, "review_due_at")
                )));
            for k in [
                "kill_criteria",
                "dissent_summary",
                "outcome",
                "outcome_notes",
            ] {
                if !field(e, k).is_empty() {
                    c = c.child(muted(format!(
                        "{}  ·  {}",
                        k.replace('_', " "),
                        field(e, k)
                    )))
                }
            }
            let mut buttons = row().flex_wrap();
            if valid(field(e, "war_room_session_id")) {
                let path = format!("/war-room/{}", field(e, "war_room_session_id"));
                buttons = buttons.child(link(("source", i), "Session", cx, move |s, w, cx| {
                    s.hub_open(&path, w, cx)
                }))
            }
            if field(e, "outcome").is_empty() {
                for outcome in ["succeeded", "mixed", "failed"] {
                    let path = format!("war-room/decisions/{}/outcome", field(e, "id"));
                    buttons = buttons.child(link((outcome, i), outcome, cx, move |s, w, cx| {
                        let path = path.clone();
                        s.form(
                            format!("Outcome · {outcome}"),
                            "Record outcome",
                            vec![area("Notes", "")],
                            w,
                            cx,
                            move |s, v, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    path.clone(),
                                    Some(json!({"outcome":outcome,"outcome_notes":v["Notes"]})),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    }))
                }
            }
            d = d.child(c.child(buttons))
        }
        d.when(list.is_empty(), |d| {
            d.child(muted("No decisions here yet."))
        })
    }
    fn calibration(&self) -> Div {
        let v = self.hub.data("Calibration");
        let mut d = stack().child(heading("Calibration")).child(
            card()
                .child(label(string(v, "calibration_grade")))
                .child(muted(format!(
                    "{} decisions    ·    {} reviewed    ·    {} due",
                    n(v, "total_decisions"),
                    n(v, "reviewed_count"),
                    n(v, "due_count")
                ))),
        );
        let mut points = array(v, "buckets")
            .iter()
            .filter_map(|b| {
                let x = b["avg_confidence_pct"].as_f64()?;
                let y = b["actual_success_pct"].as_f64()?;
                ((0.0..=100.).contains(&x) && (0.0..=100.).contains(&y) && n(b, "count") > 0)
                    .then_some((x as f32, y as f32, n(b, "count")))
            })
            .collect::<Vec<_>>();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if !points.is_empty() {
            let mut graph = div()
                .relative()
                .h(px(204.))
                .w_full()
                .border_l_1()
                .border_b_1()
                .border_color(rgb(BORDER));
            for (i, &(x, y, count)) in points.iter().enumerate() {
                let text = format!("{x:.0}% forecast · {y:.0}% outcome · {count} decisions");
                graph = graph.child(
                    div()
                        .id(("bin", i))
                        .absolute()
                        .left(relative(x / 100.))
                        .top(relative(1. - y / 100.))
                        .ml(px(-5.))
                        .mt(px(-5.))
                        .rounded_full()
                        .size(px(10.))
                        .bg(rgb(GREEN))
                        .tooltip(move |w, cx| {
                            gpui_component::tooltip::Tooltip::new(text.clone()).build(w, cx)
                        }),
                );
            }
            let curve = canvas(
                |_, _, _| {},
                move |b, _, w, _| {
                    let pt = |x: f32, y: f32| {
                        b.origin + point(b.size.width * (x / 100.), b.size.height * (1. - y / 100.))
                    };
                    for (color, vertices) in [
                        (MUTED, vec![(0., 0.), (100., 100.)]),
                        (GREEN, points.iter().map(|&(x, y, _)| (x, y)).collect()),
                    ] {
                        if vertices.len() < 2 {
                            continue;
                        }
                        let mut path = PathBuilder::stroke(px(2.));
                        path.move_to(pt(vertices[0].0, vertices[0].1));
                        for &(x, y) in &vertices[1..] {
                            path.line_to(pt(x, y))
                        }
                        if let Ok(path) = path.build() {
                            w.paint_path(path, rgb(color))
                        }
                    }
                },
            )
            .absolute()
            .inset_0();
            d = d.child(
                card()
                    .gap_3()
                    .child(label("Observed success · 0–100%"))
                    .when_some(v["brier_score"].as_f64(), |c, score| {
                        c.child(muted(format!("Brier score {score:.3}")))
                    })
                    .child(graph.child(curve))
                    .child(muted(
                        "Forecast   0% → 100%     ·     Diagonal = perfect calibration",
                    )),
            );
        }
        for b in array(v, "buckets") {
            let mut c = card().child(label(format!(
                "{}   ·   {} decisions",
                field(b, "label"),
                n(b, "count")
            )));
            for (k, title, color) in [
                ("avg_confidence_pct", "Forecast", BLUE),
                ("actual_success_pct", "Outcome", GREEN),
            ] {
                let Some(pct) = b[k]
                    .as_f64()
                    .filter(|v| n(b, "count") > 0 && (0.0..=100.0).contains(v))
                else {
                    c = c.child(row().child(muted(title).w(px(84.))).child(muted("No data")));
                    continue;
                };
                c = c.child(
                    row()
                        .child(muted(title).w(px(84.)))
                        .child(
                            div().flex_1().bg(rgb(BORDER)).rounded_full().child(
                                div()
                                    .w(relative(pct as f32 / 100.))
                                    .h(px(9.))
                                    .rounded_full()
                                    .bg(rgb(color)),
                            ),
                        )
                        .child(label(format!("{pct:.0}%"))),
                )
            }
            d = d.child(c)
        }
        for p in array(v, "persona_prescience") {
            d = d.child(muted(format!(
                "{}   ·   {} of {} decisions",
                field(p, "persona_name"),
                n(p, "prescient_count"),
                n(p, "participated_count")
            )))
        }
        d
    }
    pub(super) fn war_screen(&self, _: f32, cx: &Cx) -> Div {
        let room = &self.hub.tools.room;
        let d = match room.section {
            1 => self.ledger(false, cx),
            2 => self.ledger(true, cx),
            3 => self.calibration(),
            _ if !room.session.is_empty() => self.deliberation(self.hub.data("Session"), cx),
            _ => self.launcher(cx),
        };
        body(("room", room.section * 4 + room.tab), d)
    }
}
