use super::*;
mod evaluations;
use vesper_client_knowledge::panels::learn::{
    KlLearnOutlineUnitOrder, move_lesson, parsed_spend_limit,
};

fn outline_edit(outline: &Value, key: &str, dir: i64) -> Value {
    let mut known = Vec::new();
    let units = array(outline, "units")
        .iter()
        .map(|u| KlLearnOutlineUnitOrder {
            title: string(u, "title"),
            lessons: array(u, "lessons")
                .iter()
                .map(|l| {
                    let id = string(l, "key");
                    if (l["known"] == true) ^ (dir == 0 && id == key) {
                        known.push(id.clone())
                    }
                    id
                })
                .collect(),
        })
        .collect::<Vec<_>>();
    let order = if dir == 0 {
        units
    } else {
        move_lesson(&units, key, dir)
    };
    json!({"known":known,"units":order.into_iter().map(|u|json!({"title":u.title,"lessons":u.lessons})).collect::<Vec<_>>()})
}
fn approval(sources: i64, minutes: i64, usd: &str) -> Result<Value, String> {
    let mut body = json!({"max_sources":sources,"max_minutes":minutes});
    if !usd.trim().is_empty() {
        let cap = parsed_spend_limit(usd)
            .filter(|v| v.is_finite() && *v > 0.)
            .ok_or("Use a positive USD amount or leave the limit blank.")?;
        body["max_cost_usd"] = json!(cap);
    }
    Ok(body)
}
fn due_card(queue: &Value) -> Option<&Value> {
    let c = &array(queue, "due").first()?["card"];
    valid(field(c, "id")).then_some(c)
}

impl Workspace {
    /// Modules are made by a persona in chat, so the persona can ask about the
    /// level or scope it can't infer before it calls create_learning_module.
    pub(in crate::shell::hub) fn new_module(&mut self, w: &mut Window, cx: &mut Cx) {
        let tutors = std::iter::once((String::new(), "Default persona".to_owned()))
            .chain(
                self.personas
                    .iter()
                    .filter(|p| !self.hidden_personas.contains(&p.id))
                    .map(|p| (p.id.clone(), p.name.clone())),
            )
            .collect();
        let sheet = Sheet::new(
            "New module",
            "Tell a persona what you want to learn. They'll ask about anything they need, then draft an outline for you to approve.",
        )
        .area("What do you want to learn?", "", w, cx)
        .choices("Tutor", tutors, vec![String::new()], false)
        .action("Start chat", |s, f, w, cx| {
            s.start_module_chat(required(&f[0])?, &f[1], w, cx)
        });
        self.show_sheet(sheet, w, cx)
    }
    fn start_module_chat(
        &mut self,
        request: &str,
        tutor: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        if self.client.is_none() || self.desktop.offline {
            return Err("Vesper is offline. Try again once it reconnects.".into());
        }
        let options = crate::live::Choices {
            persona: Some(tutor.to_owned()).filter(|id| !id.is_empty()),
            ..Default::default()
        };
        let message = format!("Make me a learning module:\n\n{request}");
        self.close_sheet(cx);
        self.new_with_options(self.default_space(), options, w, cx);
        let i = self.nav.current();
        self.pages[i].begin_send(message.clone(), message, w, cx);
        cx.notify();
        Ok(())
    }
    pub(super) fn learn_page(&self, cx: &Cx) -> Div {
        let id = self.selected(Learn);
        if id.is_empty() {
            let top = row()
                .flex_wrap()
                .child(self.page_heading(Learn, cx))
                .child(link("new-course", "+ New module", cx, Self::new_module).primary());
            return stack()
                .gap_3()
                .child(top)
                .child(muted("Turn a topic into a sourced, properly ordered module, then work through it with a tutor."))
                .child(self.page_tabs(Learn, &["Modules", "Active Retention"], cx))
                .child(if self.section(Learn) == 0 { self.index_cards(Learn, cx) } else { self.retention(cx) });
        }
        let course = self.hub.data("Course");
        let summary = &course["summary"];
        if summary["id"] != id {
            return stack().child(muted("Loading module…"));
        }
        let path = format!("learn/courses/{id}");
        let state = field(summary, "state");
        let mut actions = row().flex_wrap();
        if valid(field(course, "chat_id")) {
            actions = actions.child(chat(string(course, "chat_id"), cx))
        }
        if matches!(state, "scoping" | "researching" | "authoring" | "verifying") {
            actions = actions.child(change(
                "stop",
                "Stop…",
                cx,
                "Stop building this module?".into(),
                Method::POST,
                format!("{path}/stop"),
                None,
            ))
        }
        if summary["studyable"] == true {
            actions = actions.child(change(
                "study-seed",
                "Make review cards…",
                cx,
                "Add review cards from this course?".into(),
                Method::POST,
                format!("retention/cards/from-course/{id}"),
                None,
            ));
            if n(summary, "part") < n(summary, "parts") {
                actions = actions.child(change(
                    "part",
                    "Next part…",
                    cx,
                    "Start building the next part?".into(),
                    Method::POST,
                    format!("{path}/next-part"),
                    None,
                ))
            }
        }
        let mut d = stack()
            .gap_3()
            .child(row().child(heading(title(summary))).child(status(state)))
            .child(muted(string(course, "goal")))
            .child(actions.child(clear("delete", path.clone(), summary, cx)));
        if !field(summary, "error").is_empty() {
            d = d.child(muted(string(summary, "error")).text_color(rgb(RED)))
        }
        if state == "outline_ready" {
            let outline = &course["outline"];
            let mut panel = card()
                .child(label("Review outline"))
                .child(lines_view(string(outline, "summary")));
            for unit in array(outline, "units") {
                panel = panel.child(label(title(unit)));
                for lesson in array(unit, "lessons") {
                    let key = string(lesson, "key");
                    let mut line = row().child(
                        muted(format!("{} · {} min", title(lesson), n(lesson, "minutes"))).flex_1(),
                    );
                    let known = lesson["known"] == true;
                    for (dir, name, tip) in [
                        (-1, "↑", "Move lesson up"),
                        (1, "↓", "Move lesson down"),
                        (0, "Known", "Toggle already known"),
                    ] {
                        let key = key.clone();
                        let save = format!("{path}/outline");
                        line = line.child(
                            link(format!("lesson-{key}-{dir}"), name, cx, move |s, w, cx| {
                                let data =
                                    outline_edit(&s.hub.data("Course")["outline"], &key, dir);
                                s.hub_write(Method::PUT, save.clone(), Some(data), w, cx)
                            })
                            .tooltip(tip)
                            .accessibility_label(tip)
                            .when(dir == 0 && known, |b| {
                                b.icon(hig::icon(Glyph::Check, GREEN, 13.))
                                    .bg(rgb(hig::SELECTED))
                                    .text_color(rgb(TEXT))
                            })
                            .disabled(self.hub.busy),
                        );
                    }
                    panel = panel.child(line)
                }
            }
            let approve = format!("{path}/approve");
            panel = panel.child(
                row().flex_wrap().child(
                    link("approve", "Approve & build…", cx, move |s, w, cx| {
                        let path = approve.clone();
                        s.form(
                            "Approve module",
                            "Start building",
                            vec![
                                item("Source limit", "20"),
                                item("Time limit in minutes", "30"),
                                item("Spend limit · USD (blank for no cap)", ""),
                            ],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                let data = approval(
                                    number(&f["Source limit"], 5, 200)?,
                                    number(&f["Time limit in minutes"], 5, 120)?,
                                    &f["Spend limit · USD (blank for no cap)"],
                                )?;
                                s.hub_write(Method::POST, path.clone(), Some(data), w, cx);
                                Ok(())
                            },
                        )
                    })
                    .primary(),
                ),
            );
            d = d.child(panel)
        }
        let lessons = array(course, "lessons");
        let mut nav = row().flex_wrap();
        let index = self.section(Learn).min(lessons.len().saturating_sub(1));
        for (i, l) in lessons.iter().enumerate() {
            nav = nav.child(
                tab(("lesson", i), title(l), i == index).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.hub.tools.pages.section.insert(Learn, i);
                        s.hub.tools.pages.feedback = None;
                        cx.notify()
                    },
                )),
            )
        }
        d = d.child(nav);
        if let Some(l) = lessons.get(index) {
            let key = string(l, "key");
            let tutor = format!("{path}/tutor");
            d = d.child(row().child(heading(title(l))).child(link(
                "ask-tutor",
                "Ask tutor…",
                cx,
                move |s, w, cx| {
                    let (tutor, key) = (tutor.clone(), key.clone());
                    s.form(
                        "Ask the course tutor",
                        "Send to tutor",
                        vec![area("Question", "")],
                        w,
                        cx,
                        move |s, f, w, cx| {
                            let data = json!({"lesson":key,"body":required(&f["Question"])?});
                            s.hub_write(Method::POST, tutor.clone(), Some(data), w, cx);
                            Ok(())
                        },
                    )
                },
            )));
            d = d.child(
                row()
                    .flex_wrap()
                    .child(muted(format!("{} min", n(l, "minutes"))))
                    .child(status(field(l, "progress"))),
            );
            let prereqs = lines(l, "shaky_prereqs");
            if !prereqs.is_empty() {
                d = d.child(label(format!("Review first · {}", prereqs.join(", "))));
            }
            for goal in lines(l, "objectives") {
                d = d.child(lines_view(format!("• {goal}")));
            }
            for (i, b) in array(l, "body").iter().enumerate() {
                let text = string(b, "text");
                d = match field(b, "kind") {
                    "heading" => d.child(label(text).text_size(px(18.))),
                    "code" => d.child(card().child(lines_view(text).font_family("Menlo"))),
                    kind @ ("chart" | "diagram") => {
                        let (format, source) = if kind == "chart" {
                            ("chart", text)
                        } else if array(b, "steps").is_empty() {
                            ("svg-image", text)
                        } else {
                            (
                                "svg-steps",
                                format!("{}\n{}", text, lines(b, "steps").join("\n")),
                            )
                        };
                        d.child(rich::lesson_block(format, &source))
                            .child(muted(string(b, "alt")))
                            .child(lines_view(string(b, "caption")))
                    }
                    _ => d.child(rich::body(900000 + i, &text, false)),
                };
                let mut refs = row().flex_wrap();
                for (j, num) in array(b, "sources").iter().enumerate() {
                    if let Some(source) = array(course, "sources").iter().find(|s| s["n"] == *num) {
                        let text = format!("[{num}] {}", title(source));
                        let url = string(source, "url");
                        if url::Url::parse(&url)
                            .is_ok_and(|v| matches!(v.scheme(), "https" | "http"))
                        {
                            refs = refs.child(link(
                                format!("source-{i}-{j}"),
                                format!("{text} ↗"),
                                cx,
                                move |_, _, cx| cx.open_url(&url),
                            ));
                        } else {
                            refs = refs.child(muted(text))
                        }
                    }
                }
                if !array(b, "sources").is_empty() {
                    d = d.child(refs)
                }
            }
            for (i, c) in array(l, "checks").iter().enumerate() {
                let check = string(c, "id");
                if !valid(&check) {
                    continue;
                }
                let submit = format!("{path}/checks/{check}/attempts");
                let mut q = card().child(label(string(c, "prompt")));
                let attempt = field(c, "ungraded_attempt_id");
                let reveal = &c["reveal"];
                if c["solved"] == true {
                    q = q.child(chip("Solved", GREEN));
                } else if c["last_correct"] == false && !valid(attempt) {
                    q = q.child(label("Not quite · try again"))
                }
                if valid(attempt) {
                    q = q.child(lines_view(format!(
                        "Your answer · {}",
                        lines(c, "ungraded_response").join(" ")
                    )));
                }
                let answer = lines(reveal, "answer");
                if !answer.is_empty() {
                    q = q.child(lines_view(format!("Answer · {}", answer.join(" → "))));
                }
                for name in ["rubric", "explanation"] {
                    if !field(reveal, name).is_empty() {
                        q = q.child(lines_view(string(reveal, name)));
                    }
                }
                if valid(attempt) {
                    let mut grades = row()
                        .flex_wrap()
                        .child(label("Does your answer meet the rubric?"));
                    for (correct, caption) in [(true, "Yes"), (false, "Not quite")] {
                        let grade = format!("{path}/attempts/{attempt}/grade");
                        grades = grades.child(
                            link(
                                format!("grade-{i}-{correct}"),
                                caption,
                                cx,
                                move |s, w, cx| {
                                    s.hub_write(
                                        Method::POST,
                                        grade.clone(),
                                        Some(json!({"correct":correct})),
                                        w,
                                        cx,
                                    )
                                },
                            )
                            .disabled(self.hub.busy),
                        );
                    }
                    q = q.child(grades)
                } else if c["solved"] != true {
                    let options = lines(c, "options");
                    let name = match field(c, "kind") {
                        "mcq" => "Choose one",
                        "order" => "Arrange in order",
                        _ => "Your answer",
                    };
                    let prompt = string(c, "prompt");
                    q=q.child(link(("answer",i),"Answer…",cx,move|s,w,cx|{
 let submit=submit.clone();
 let initial=if name=="Arrange in order"{json!(options).to_string()}else{String::new()};
 s.form(prompt.clone(),"Submit answer",vec![area(name,initial),item("Confidence","2")],w,cx,move|s,f,w,cx|{
 let response=if name=="Arrange in order"{serde_json::from_str::<Vec<String>>(&f[name]).map_err(|_|"Check the order")?}else{vec![required(&f[name])?.to_owned()]};
 let data=json!({"response":response,"confidence":number(&f["Confidence"],0,3)?});
 s.hub_write(Method::POST,submit.clone(),Some(data),w,cx);Ok(())
 });
 if let Some(form)=&mut s.hub.tools.form{form.answers=options.clone();}
 }).disabled(self.hub.busy));
                }
                d = d.child(q);
            }
        }
        d
    }
    fn retention(&self, cx: &Cx) -> Div {
        let queue = self.hub.data("Study queue");
        let stats = &queue["stats"];
        let mut d = stack().gap_3().child(
            row()
                .child(label(format!("{} due   ·   {} reviewed today   ·   {} day streak", n(stats, "due_now"), n(stats, "reviewed_today"), n(stats, "streak_days"))).flex_1())
                .child(link("card", "+ New card", cx, |s, w, cx| {
                    s.form("New review card", "Save", vec![item("Deck", "General"), area("Question", ""), area("Answer", "")], w, cx, |s, f, w, cx| {
                        let data = json!({"front":required(&f["Question"])?,"back":required(&f["Answer"])?,"deck":f["Deck"]});
                        s.hub_write(Method::POST, "retention/cards".into(), Some(data), w, cx);
                        Ok(())
                    })
                })),
        );
        let state = &self.hub.tools.pages;
        d = d.child(muted(format!(
            "{} cards · {} new · {} learning · {:.0}% average retrievability",
            n(stats, "total_cards"),
            n(stats, "new_count"),
            n(stats, "learning_count"),
            stats["avg_retrievability"].as_f64().unwrap_or_default() * 100.
        )));
        let mut decks = row().flex_wrap();
        for (idx, name) in std::iter::once("")
            .chain(array(stats, "decks").iter().map(|d| field(d, "name")))
            .enumerate()
        {
            let key = name.to_string();
            decks = decks.child(
                tab(
                    ("deck", idx),
                    if name.is_empty() {
                        "All decks".into()
                    } else {
                        let entry = &array(stats, "decks")[idx - 1];
                        format!("{} · {} due / {}", key, n(entry, "due"), n(entry, "total"))
                    },
                    state.deck == key,
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pages.deck = key.clone();
                    s.reload_cards(w, cx)
                })),
            )
        }
        d = d.child(decks.child(link(
            "browse",
            if state.browse_cards {
                "Study"
            } else {
                "Browse cards"
            },
            cx,
            |s, w, cx| {
                s.hub.tools.pages.browse_cards ^= true;
                s.reload_cards(w, cx)
            },
        )));
        if state.browse_cards {
            let search = &self.hub.library.cards;
            let cards = self.hub.rows("Deck cards", "cards");
            let status = if self.hub.failed.contains(&"Deck cards") {
                "Couldn’t load cards.".to_owned()
            } else if self.hub.data("Deck cards").is_null() {
                "Searching…".to_owned()
            } else if cards.is_empty() {
                "No matching cards".to_owned()
            } else if cards.len() >= 500 {
                "First 500 matches · narrow your search".to_owned()
            } else {
                format!("{} matching", cards.len())
            };
            d = d
                .child(Input::new(search).aria_label("Search cards"))
                .child(muted(status));
            for (i, c) in cards.iter().enumerate() {
                let id = field(c, "id");
                if !valid(id) {
                    continue;
                }
                let path = format!("retention/cards/{id}");
                let suspend = c["suspended"] != true;
                let update = path.clone();
                d = d.child(
                    card()
                        .child(label(string(c, "front")))
                        .child(muted(string(c, "back")))
                        .child(
                            row()
                                .child(muted(string(c, "deck")))
                                .child(link(
                                    ("suspend", i),
                                    if suspend { "Suspend" } else { "Resume" },
                                    cx,
                                    move |s, w, cx| {
                                        s.hub_write(
                                            Method::PATCH,
                                            update.clone(),
                                            Some(json!({"suspended":suspend})),
                                            w,
                                            cx,
                                        )
                                    },
                                ))
                                .child(change(
                                    ("remove", i),
                                    "Delete…",
                                    cx,
                                    format!(
                                        "Delete “{}” and its review history?",
                                        field(c, "front").chars().take(100).collect::<String>()
                                    ),
                                    Method::DELETE,
                                    path,
                                    None,
                                )),
                        ),
                )
            }
            return d;
        }
        if queue.is_null() {
            return d.child(muted(if self.hub.failed.contains(&"Study queue") {
                "Couldn’t load reviews."
            } else {
                "Loading reviews…"
            }));
        }
        if let Some(c) = due_card(queue) {
            let mut panel = card()
                .child(muted(format!(
                    "{} · {:.0}% retrievability",
                    field(c, "deck"),
                    queue["due"][0]["retrievability"]
                        .as_f64()
                        .unwrap_or_default()
                        * 100.
                )))
                .child(heading(string(c, "front")));
            if let Some(url) = super::super::super::library::card_source(c) {
                let source = c.clone();
                panel = panel.child(link(
                    "card-source",
                    format!("Open source · {}", field(c, "source_title")),
                    cx,
                    move |s, w, cx| {
                        if field(&source, "source_kind") == "pdf" {
                            s.hub_open(&url, w, cx)
                        } else {
                            s.open_library_source(
                                field(&source, "source_id"),
                                Some(source.clone()),
                                w,
                                cx,
                            )
                        }
                    },
                ));
            }
            if state.reveal
                && state
                    .review_start
                    .as_ref()
                    .is_some_and(|(id, _)| c["id"] == *id)
            {
                let mut actions = row().flex_wrap();
                for (i, t) in ["Again", "Hard", "Good", "Easy"].into_iter().enumerate() {
                    let next = field(&queue["due"][0]["previews"], &t.to_ascii_lowercase());
                    actions = actions.child(
                        link(
                            t,
                            format!("{} · {t} {next}", i + 1),
                            cx,
                            move |s, w, cx| s.study_action(i + 1, w, cx),
                        )
                        .disabled(self.hub.busy),
                    )
                }
                panel = panel.child(lines_view(string(c, "back"))).child(actions)
            } else {
                panel = panel.child(link("reveal", "Show answer · Space", cx, |s, w, cx| {
                    s.study_action(0, w, cx)
                }))
            }
            d = d.child(panel)
        } else {
            d = d.child(muted("Review queue is clear."))
        }
        d
    }
    pub(in crate::shell::hub) fn search_deck(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.route() == Some(Route::Page(Learn))
            && let Some((key, path)) = self
                .page_keys(Learn)
                .into_iter()
                .find(|(key, _)| *key == "Deck cards")
        {
            self.fetch_hub(key, path, w, cx)
        }
    }
    fn reload_cards(&mut self, w: &mut Window, cx: &mut Cx) {
        for key in ["Deck cards", "Study queue"] {
            self.hub.pending.remove(key);
            self.hub.data.remove(key);
        }
        self.hub.tools.pages.reveal = false;
        self.refresh_hub(w, cx)
    }
    fn study_action(&mut self, rating: usize, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy {
            return;
        }
        let Some(c) = due_card(self.hub.data("Study queue")) else {
            return;
        };
        let id = string(c, "id");
        let state = &mut self.hub.tools.pages;
        if rating == 0 {
            state.reveal = true;
            state.review_start = Some((id, std::time::Instant::now()));
            cx.notify();
            return;
        }
        if let Some((k, time)) = &state.review_start
            && state.reveal
            && k == &id
        {
            let ms = time.elapsed().as_millis().min(3600000) as i64;
            self.hub_write(
                Method::POST,
                format!("retention/cards/{id}/review"),
                Some(json!({"rating":rating,"duration_ms":ms})),
                w,
                cx,
            )
        }
    }
    pub(in crate::shell) fn study_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Cx) {
        if self.route() != Some(Route::Page(Learn))
            || self.section(Learn) != 1
            || !self.selected(Learn).is_empty()
            || self.hub.tools.pages.browse_cards
            || self.hub.tools.form.is_some()
            || self.hub.tools.sheet.is_some()
            || self.hub.confirmation.is_some()
            || self.palette.is_some()
            || self.searching
            || self.account.showing
            || !self.focus.is_focused(w)
            || e.keystroke.modifiers != Default::default()
        {
            return;
        }
        let rating = match e.keystroke.key.as_str() {
            "space" => 0,
            "1" => 1,
            "2" => 2,
            "3" => 3,
            "4" => 4,
            _ => return,
        };
        self.study_action(rating, w, cx);
        cx.stop_propagation();
    }
    #[cfg(feature = "snapshots")]
    pub(in crate::shell) fn promote_eval(
        &mut self,
        prompt: String,
        expected: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.open_page(Evals, "", w, cx);
        if self.hub.tools.form.is_some() {
            self.hub.notice =
                Some("Finish the open evaluation draft before promoting another answer.".into());
            return;
        }
        self.form("Promote to Eval · review the prompt and answer","Create suite",vec![item("Suite name","Chat regression"),item("Case name","Selected answer"),area("Prompt",prompt),area("Expected output",expected),item("Assertion","exact")],w,cx,|s,f,w,cx|{
           let expected=required(&f["Expected output"])?;
           let data=json!({"name":required(&f["Suite name"])?,"cases":[{"name":required(&f["Case name"])?,"prompt":required(&f["Prompt"])?,"expected_output":expected,"assertions":[{"kind":f["Assertion"],"value":expected}]}]});
           s.hub_write(Method::POST,"evals/suites".into(),Some(data),w,cx);
           Ok(())
        });
    }
    pub(super) fn evals_page(&self, cx: &Cx) -> Div {
        let id = self.selected(Evals);
        let mut d = stack().gap_3();
        if id.is_empty() {
            d = d
                .child(
                    row().child(self.page_heading(Evals, cx)).child(
                        link("new", "+ New suite", cx, |s, w, cx| {
                            s.eval_form(Value::Null, w, cx)
                        })
                        .primary(),
                    ),
                )
                .child(self.index_cards(Evals, cx))
                .when(!self.hub.rows("Suites", "presets").is_empty(), |v| {
                    v.child(label("Starter suites"))
                });
            for (i, v) in self.hub.rows("Suites", "presets").iter().enumerate() {
                let body = json!({"name":title(v),"preset":v["id"]});
                d = d.child(
                    card()
                        .child(row().child(label(title(v)).flex_1()).child(link(
                            ("install", i),
                            "Install",
                            cx,
                            move |s, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    "evals/suites".into(),
                                    Some(body.clone()),
                                    w,
                                    cx,
                                )
                            },
                        )))
                        .child(muted(string(v, "description"))),
                )
            }
            return d;
        }
        let v = self.hub.data("Suite");
        if v["id"] != id {
            return d.child(muted("Loading suite…"));
        }
        let old = v.clone();
        let section = self.section(Evals);
        let runs = self.hub.rows("Evaluations", "runs");
        let mut tabs = strip();
        for (i, name) in [
            format!("Cases   {}", array(v, "cases").len()),
            format!("Runs   {}", runs.len()),
            "Compare".into(),
            "Source".into(),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(strip_tab(("eval-section", i), name, section == i).on_click(
                cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pages.section.insert(Evals, i);
                    if i == 2 {
                        s.default_pair();
                    }
                    s.refresh_tool(Route::Page(Evals), w, cx);
                    cx.notify()
                }),
            ));
        }
        d = d
            .child(
                row()
                    .flex_wrap()
                    .child(title_text(title(v)).flex_1().min_w(px(150.)))
                    .child(link("edit", "Edit suite…", cx, move |s, w, cx| {
                        s.eval_form(old.clone(), w, cx)
                    }))
                    .child(
                        link("run", "Run suite…", cx, Self::run_evaluation)
                            .disabled(array(v, "cases").is_empty())
                            .primary(),
                    ),
            )
            .child(meta(string(v, "description")))
            .child(tabs);
        if section == 3 {
            let suite = v.clone();
            return d
                .child(
                    row()
                        .flex_wrap()
                        .child(link("edit-source", "Edit JSON…", cx, move |s, w, cx| {
                            s.eval_form(suite.clone(), w, cx)
                        }))
                        .child(clear("del", format!("evals/suites/{id}"), v, cx)),
                )
                .child(panel().p_4().font_family("Menlo").child(format!("{v:#}")));
        }
        if section == 2 {
            return d.child(self.comparison_panel(cx));
        }
        if section == 0 {
            let suite = v.clone();
            d = d.child(link("add-case", "Add case…", cx, move |s, w, cx| {
                s.case_editor(suite.clone(), None, w, cx)
            }));
            for (index, case) in array(v, "cases").iter().enumerate() {
                let suite = v.clone();
                d = d.child(
                    card()
                        .child(row().child(label(title(case))).child(link(
                            ("edit-case", index),
                            "Edit case…",
                            cx,
                            move |s, w, cx| s.case_editor(suite.clone(), Some(index), w, cx),
                        )))
                        .child(muted(string(case, "prompt"))),
                )
            }
            return d;
        }
        if runs.is_empty() {
            return d.child(meta("No runs yet. Run the suite to see case results."));
        }
        d = d.child(section_title("Runs"));
        for (i, r) in self.hub.rows("Evaluations", "runs").iter().enumerate() {
            let rid = string(r, "id");
            let baseline = (id.to_owned(), rid.clone());
            let chosen = self.hub.tools.pages.baseline.as_ref() == Some(&baseline);
            d = d.child(
                row()
                    .child(link(("run", i), string(r, "label"), cx, move |s, w, cx| {
                        s.hub.tools.pages.sub.insert(Evals, rid.clone());
                        s.choose_tool(Route::Page(Evals), w, cx)
                    }))
                    .child(status(field(r, "status")))
                    .child(muted(string(r, "model")))
                    .child(link(
                        ("baseline", i),
                        if chosen {
                            "Clear baseline"
                        } else {
                            "Set baseline"
                        },
                        cx,
                        move |s, w, cx| {
                            s.hub.tools.pages.baseline = (!chosen).then(|| baseline.clone());
                            s.refresh_tool(Route::Page(Evals), w, cx)
                        },
                    )),
            )
        }
        let detail = self.hub.data("Evaluation");
        if detail["run"]["id"] == self.sub(Evals) {
            d = d.children(
                array(detail, "case_results")
                    .iter()
                    .map(evaluations::case_result),
            );
        }
        d
    }
    fn case_editor(&mut self, suite: Value, index: Option<usize>, w: &mut Window, cx: &mut Cx) {
        let case = index.map(|i| &suite["cases"][i]).unwrap_or(&Value::Null);
        let mut sh = Sheet::new(
            "Evaluation case",
            "Choose a check in the last row to add an assertion. Leave unused limits blank.",
        )
        .line("Name", field(case, "name"), w, cx)
        .area("Prompt", field(case, "prompt"), w, cx)
        .area("System instruction", field(case, "system_prompt"), w, cx)
        .area("Expected output", field(case, "expected_output"), w, cx);
        let checks = array(case, "assertions");
        for (i, a) in checks
            .iter()
            .chain(std::iter::once(&Value::Null))
            .enumerate()
        {
            let n = i + 1;
            let mut kinds = vec![
                "Skip",
                "contains",
                "not_contains",
                "regex",
                "exact",
                "json_valid",
                "json_path_equals",
                "max_latency_ms",
                "max_tokens",
                "min_length",
                "max_length",
                "word_count_range",
                "rubric",
            ];
            let kind = a["kind"].as_str().unwrap_or("Skip");
            if !kinds.contains(&kind) {
                kinds.push(kind)
            }
            sh = sh
                .pick(&format!("Assertion {n}"), &kinds, kind)
                .area(&format!("{n} · Value"), field(a, "value"), w, cx)
                .line(&format!("{n} · JSON path"), field(a, "path"), w, cx);
            for k in ["min", "max", "weight"] {
                sh = sh.line(
                    &format!("{n} · {k}"),
                    a[k].as_f64().map(|x| x.to_string()).unwrap_or_default(),
                    w,
                    cx,
                )
            }
        }
        self.show_sheet(sh.action("Save case",move|s,f,w,cx|{
            let mut cases=array(&suite,"cases").to_vec();
            let mut c=index.map(|i|cases[i].clone()).unwrap_or_else(||json!({}));
            c["name"]=json!(required(&f[0])?);
            c["prompt"]=json!(required(&f[1])?);
            c["system_prompt"]=json!(f[2]);
            c["expected_output"]=json!(f[3]);
            let mut checks=vec![];
            for (i,row) in f[4..].as_chunks::<6>().0.iter().enumerate(){
                if row[0]=="Skip"{continue}
                let mut a=c["assertions"].get(i).cloned().unwrap_or_else(||json!({}));
                a["kind"]=json!(row[0]);
                a["value"]=json!(row[1]);
                a["path"]=json!(row[2]);
                for (k,value) in ["min","max","weight"].into_iter().zip(&row[3..]){
                    let value=value.trim();
                    let num=if value.is_empty(){0.}else{value.parse::<f64>().ok().filter(|x|x.is_finite()).ok_or_else(||format!("Check {k} on assertion {}",i+1))?};
                    a[k]=json!(num)
                }
                checks.push(a)
            }
            c["assertions"]=json!(checks);
            if let Some(i)=index{cases[i]=c}else{cases.push(c)}
            s.sheet_request(Method::PATCH,format!("/api/v1/evals/suites/{}",field(&suite,"id")),Some(json!({"name":suite["name"],"description":field(&suite,"description"),"cases":cases})),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.refresh_hub(w,cx)});
            Ok(())
        }),w,cx)
    }

    pub(in crate::shell::hub::tools) fn eval_form(
        &mut self,
        v: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let id = string(&v, "id");
        let cases = if v.is_null() {
            "[]".into()
        } else {
            serde_json::to_string_pretty(&v["cases"]).unwrap()
        };
        self.form(
            "Evaluation suite",
            "Save",
            vec![item("Name", field(&v, "name")), area("Description", field(&v, "description")), area("Cases · JSON", cases),item("Add case · name",""),area("Prompt",""),item("Assertion","contains"),area("Expected output","")],
            w,
            cx,
            move |s, f, w, cx| {
                let mut cases = read_json(&f["Cases · JSON"])?;
                if !cases.is_array() {
                    return Err("Use a list of cases.".into());
                }
                if let Some(list)=cases.as_array_mut() && ["Add case · name","Prompt","Expected output"].iter().any(|k| !f[k].trim().is_empty()){
                    let expected=required(&f["Expected output"])?;
                    list.push(json!({"name":required(&f["Add case · name"])?,"prompt":required(&f["Prompt"])?,"expected_output":expected,"assertions":[{"kind":f["Assertion"],"value":expected}]}));
                }
                let data = json!({"name":required(&f["Name"])?,"description":f["Description"],"cases":cases});
                let (m, path) = if id.is_empty() { (Method::POST, "evals/suites".into()) } else { (Method::PATCH, format!("evals/suites/{id}")) };
                s.hub_write(m, path, Some(data), w, cx);
                Ok(())
            },
        )
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn lesson_controls_submit_one_choice_ordered_values_and_boolean_grades(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let writes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = writes.clone();
    let handle = cx.open_window(size(px(1300.), px(960.)), |w,cx| {
        let client = crate::live::documents_fixture(cx, move |method,path,body| {
            if method == Method::POST {
                log.borrow_mut().push((path.to_string(),body));
                return Value::Null;
            }
            if path != "/api/v1/learn/courses/demo" {
                return json!([]);
            }
            let mut check = json!({"id":"check","prompt":"Pick a color","options":["Blue","Red"]});
            match log.borrow().len() {
                0 => check["kind"] = json!("mcq"),
                1 => check["kind"] = json!("order"),
                _ => {
                    check["kind"] = json!("short");
                    check["ungraded_attempt_id"] = json!("trial");
                    check["ungraded_response"] = json!(["Blue"]);
                    check["reveal"] = json!({"rubric":"Check the color."});
                }
            }
            let lesson = json!({"key":"intro","title":"Introduction","checks":[check]});
            json!({"summary":{"id":"demo","topic":"Color","state":"ready"},"chat_id":"course-chat","lessons":[lesson]})
        }, |_| vec![]);
        let ws = cx.new(|cx| Workspace::new(w,cx));
        ws.update(cx, |s,cx| {
            s.client = Some(client);
            s.hub.appearance.still = true;
            s.open_page(Learn, "demo", w, cx);
        });
        gpui_component::Root::new(ws,w,cx)
    });
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for cmd in [
        "hub-Answer…",
        "hub-Blue",
        "hub-Red",
        "hub-Certain",
        "hub-Submit answer",
        "hub-Answer…",
        "hub-Move up",
        "hub-Submit answer",
        "hub-Not quite",
        "hub-Yes",
    ] {
        let bounds = ui
            .debug_bounds(cmd)
            .unwrap_or_else(|| panic!("Missing {cmd}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    }
    let log = writes.borrow();
    assert_eq!(log[0].1, json!({"response":["Red"],"confidence":3}));
    assert_eq!(log[1].1["response"], json!(["Red", "Blue"]));
    assert!(log[2].0.ends_with("/attempts/trial/grade"));
    assert_eq!(log[2].1, json!({"correct":false}));
    assert_eq!(log[3].1, json!({"correct":true}));
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn new_module_asks_in_words_and_hands_off_to_the_chosen_persona(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, chats) =
        cx.update(|cx| crate::live::space_fixture_with(cx, |_| json!({"courses":[]})));
    let mut view = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.hub.appearance.still = true;
            for (id, name) in [("iris", "Iris"), ("sage", "Sage")] {
                s.personas
                    .push(serde_json::from_value(json!({"id":id,"name":name})).unwrap());
            }
            s.hidden_personas.insert("sage".into());
            s.show_route(Route::Page(Learn), w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    fn click(ui: &mut gpui::VisualTestContext, id: &'static str) {
        let b = ui
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"));
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
    }
    ui.run_until_parked();
    click(&mut ui, "hub-+ New module");
    assert!(
        ui.debug_bounds("hub-Build outline").is_none(),
        "the old form is gone"
    );
    assert!(
        ui.debug_bounds("hub-Sage").is_none(),
        "hidden personas aren't offered"
    );
    let tabs = ui.read(|cx| ws.read(cx).nav.len());
    click(&mut ui, "hub-Start chat");
    ui.read(|cx| {
        let s = ws.read(cx);
        assert!(s.sheet_open(), "an empty request keeps the sheet open");
        assert_eq!(s.nav.len(), tabs);
    });
    assert!(chats.is_empty());
    // The box has focus as the sheet opens, so typing goes straight in.
    ui.simulate_input("Postgres MVCC, I know SQL");
    click(&mut ui, "hub-Iris");
    click(&mut ui, "hub-Start chat");
    let sent = chats.try_recv().expect("a new chat opened");
    let crate::live::Intent::Send { text, options, .. } = sent.try_recv().expect("sent") else {
        panic!("expected a send")
    };
    assert_eq!(
        text,
        "Make me a learning module:\n\nPostgres MVCC, I know SQL"
    );
    assert_eq!(options.persona.as_deref(), Some("iris"));
    ui.read(|cx| {
        let s = ws.read(cx);
        assert!(!s.sheet_open());
        assert_eq!(s.nav.len(), tabs + 1);
    });
}
