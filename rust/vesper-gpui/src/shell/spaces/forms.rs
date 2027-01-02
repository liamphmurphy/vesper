use super::*;
pub(in crate::shell) mod advanced;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Space,
    Text,
    Website,
    Task,
    Entry,
    Repo,
    Folder,
    PageLink,
}
use Kind::{Entry, Folder, PageLink, Repo, Space, Task, Text, Website};

pub(super) struct Form {
    kind: Kind,
    original: Value,
    title: Entity<InputState>,
    description: Entity<InputState>,
    body: Entity<TextareaState>,
    options: Value,
    advanced: Option<advanced::Advanced>,
}

pub(super) fn defaults(space: &Value) -> Value {
    json!({
        "default_backend":space["default_backend"].as_str().unwrap_or("microvm"),
        "host_locked":space["host_locked"].as_bool().unwrap_or(false),
        "host_approval_mode":space["host_approval_mode"].as_str().unwrap_or("prompt"),
        "host_node_id":s(space,"host_node_id"),
        "space_memory":space["space_memory"].as_bool().unwrap_or(true),
        "color":space["color"].as_str().unwrap_or("green"),
        "persona_id":s(space,"persona_id"),
        "connector_ids":list(space,"connector_ids"),
        "coordinator_enabled":!s(space,"coordinator_chat_id").is_empty(),
        "coordinator_max_parallel":space["coordinator_max_parallel"].as_i64().unwrap_or(4),
        "coordinator_thread_budget_tokens":num(space,"coordinator_thread_budget_tokens"),
        "coordinator_default_tier":space["coordinator_default_tier"].as_str().unwrap_or("auto")
    })
}

pub(super) fn payload(
    kind: Kind,
    original: &Value,
    mut options: Value,
    title: &str,
    description: &str,
    body: &str,
) -> std::result::Result<Value, &'static str> {
    let title = title.trim();
    let max = match kind {
        Space => 80,
        Entry => 200,
        Folder | PageLink => 500,
        Repo => usize::MAX,
        _ => 300,
    };
    if title.is_empty() && kind != Website {
        return Err("Fill in the required field.");
    }
    if title.chars().count() > max {
        return Err("The name, title or path is too long.");
    }
    if matches!(kind, Task | Space) && body.chars().count() > 4000 {
        return Err("Use up to 4,000 characters.");
    }
    let value = match kind {
        Space => {
            if description.chars().count() > 300 {
                return Err("Use up to 300 characters for the description.");
            }
            if list(&options, "connector_ids").len() > 50 {
                return Err("Choose up to 50 connectors.");
            }
            if options["host_locked"] == true {
                options["default_backend"] = json!("microvm");
            }
            options["name"] = json!(title);
            options["description"] = json!(description);
            options["instructions"] = json!(body);
            if options["coordinator_thread_budget_tokens"] == 0 {
                options
                    .as_object_mut()
                    .unwrap()
                    .remove("coordinator_thread_budget_tokens");
                if num(original, "coordinator_thread_budget_tokens") > 0 {
                    options["clear_coordinator_thread_budget"] = json!(true);
                }
            }
            if original.is_null() {
                if options["persona_id"] == "" {
                    options.as_object_mut().unwrap().remove("persona_id");
                }
            } else {
                let before = defaults(original);
                options
                    .as_object_mut()
                    .unwrap()
                    .retain(|k, v| *v != before[k.as_str()] && *v != original[k.as_str()]);
                if options.as_object().unwrap().is_empty() {
                    return Err("No changes yet.");
                }
            }
            options
        }
        Text => {
            if body.trim().is_empty() || body.chars().count() > 400000 {
                return Err("Enter up to 400,000 characters of text.");
            }
            json!({"kind":"text","title":title,"text":body})
        }
        Website => {
            let url = description.trim();
            if !(url.starts_with("https://") || url.starts_with("http://"))
                || url.chars().count() > 2000
            {
                return Err("Enter an HTTP or HTTPS URL of up to 2,000 characters.");
            }
            let mut value = json!({"kind":"website","url":url});
            if !title.is_empty() {
                value["title"] = json!(title)
            }
            value
        }
        Task => json!({"title":title,"notes":body}),
        Entry => {
            if description.chars().count() > 300 || body.chars().count() > 20000 {
                return Err("Use up to 300 characters for the summary and 20,000 for the body.");
            }
            json!({"title":title,"summary":description,"body":body})
        }
        Repo => json!({"repo_url":title,"read_only":options["read_only"]==true}),
        Folder | PageLink => {
            json!({"kind":if kind==Folder{"folder"}else{"page"},"path":title,"pinned":options["pinned"]==true})
        }
    };
    Ok(value)
}

impl Workspace {
    pub(super) fn edit_space(&mut self, w: &mut Window, cx: &mut Cx) {
        let space = self.space_view.get("space").clone();
        self.begin_form(Space, space, w, cx);
        self.read_host_nodes(w, cx);
        if !self.space_view.data.contains_key("connectors") {
            self.read_spaces("connectors", false, w, cx)
        }
    }
    pub(super) fn begin_form(&mut self, kind: Kind, original: Value, w: &mut Window, cx: &mut Cx) {
        let title = input(
            match kind {
                Space => "Name",
                Repo => "Repository URL",
                Folder | PageLink => "Knowledge path",
                Website => "Optional title",
                _ => "Title",
            },
            s(&original, if kind == Space { "name" } else { "title" }),
            w,
            cx,
        );
        let description = input(
            if kind == Website {
                "https://"
            } else if kind == Entry {
                "Summary"
            } else {
                "Description"
            },
            s(
                &original,
                if kind == Entry {
                    "summary"
                } else {
                    "description"
                },
            ),
            w,
            cx,
        );
        let text = s(
            &original,
            match kind {
                Space => "instructions",
                Task => "notes",
                _ => "body",
            },
        )
        .to_owned();
        let body = cx.new(|cx| TextareaState::new(w, cx).rows(5).default_value(text));
        cx.observe(&body, |_, _, cx| cx.notify()).detach();
        title.update(cx, |state, cx| state.focus(w, cx));
        let v = &mut self.space_view;
        v.error = None;
        v.confirm = None;
        let options = if kind == Space {
            defaults(&original)
        } else {
            json!({"read_only":true,"pinned":false})
        };
        v.form = Some(Form {
            advanced: (kind == Space).then(|| advanced::Advanced::new(&original, w, cx)),
            kind,
            original,
            title,
            description,
            body,
            options,
        });
        cx.notify()
    }
    fn submit_space_form(&mut self, w: &mut Window, cx: &mut Cx) {
        let v = &mut self.space_view;
        let Some(f) = &v.form else { return };
        let mut options = f.options.clone();
        if let Some(a) = &f.advanced
            && let Err(e) = a.apply(&f.original, &mut options, cx)
        {
            v.error = Some(e);
            cx.notify();
            return;
        }
        let data = match payload(
            f.kind,
            &f.original,
            options,
            &f.title.read(cx).value(),
            &f.description.read(cx).value(),
            &f.body.read(cx).value(),
        ) {
            Ok(data) => data,
            Err(e) => {
                v.error = Some(e);
                cx.notify();
                return;
            }
        };
        let base = v.path();
        let path = match f.kind {
            Space => {
                if v.id.is_none() {
                    "/chat-spaces".into()
                } else {
                    base
                }
            }
            Text | Website => format!("{base}/sources"),
            Repo => format!("{base}/repositories"),
            Folder | PageLink => format!("{base}/knowledge"),
            Task => format!("{base}/tasks"),
            Entry => "/memories".into(),
        };
        let (method, path) = if f.original.is_null() {
            (Method::POST, path)
        } else if f.kind == Space {
            (Method::PATCH, path)
        } else {
            (Method::PATCH, format!("{path}/{}", s(&f.original, "id")))
        };
        self.write_space(method, path, Some(data), w, cx)
    }

    pub(super) fn space_form(&self, f: &Form, cx: &mut Cx) -> Div {
        let v = &self.space_view;
        let busy = v.saving;
        let mut body = panel()
            .child(heading(match f.kind {
                Space => "Space settings",
                Text => "Add text",
                Website => "Add website",
                Repo => "Attach repository",
                Task => {
                    if f.original.is_null() {
                        "New task"
                    } else {
                        "Edit task"
                    }
                }
                Entry => "Edit memory",
                Folder => "Link Knowledge folder",
                PageLink => "Link Knowledge page",
            }))
            .child(Input::new(&f.title).disabled(busy));
        if matches!(f.kind, Space | Entry | Website) {
            body = body.child(Input::new(&f.description).disabled(busy))
        }
        if matches!(f.kind, Space | Text | Entry | Task) {
            let label = match f.kind {
                Space => format!(
                    "Instructions  ·  {} / 4000",
                    f.body.read(cx).value().chars().count()
                ),
                Task => "Notes".into(),
                _ => "Text".into(),
            };
            body = body
                .child(hint(label))
                .child(Textarea::new(&f.body).disabled(busy))
        }
        let choice = |key: &'static str, value: String, label: String, on: bool, cx: &mut Cx| {
            selected(
                button(
                    format!("option-{key}-{value}"),
                    label,
                    cx,
                    move |this, _, cx| {
                        if let Some(form) = &mut this.space_view.form {
                            let o = &mut form.options;
                            if key == "connector_ids" {
                                if let Some(ids) = o[key].as_array_mut() {
                                    if ids.iter().any(|x| x == &value) {
                                        ids.retain(|x| x != &value)
                                    } else {
                                        ids.push(json!(value))
                                    }
                                }
                            } else if o[key].is_number() {
                                if let Ok(number) = value.parse::<i64>() {
                                    o[key] = json!(number);
                                }
                            } else if o[key].is_boolean() {
                                o[key] = json!(!on)
                            } else {
                                o[key] = json!(value)
                            }
                            cx.notify()
                        }
                    },
                ),
                on,
            )
            .disabled(busy)
        };
        let toggle = |key: &'static str, label: &str, cx: &mut Cx| {
            let on = f.options[key] == true;
            choice(key, String::new(), label.into(), on, cx).icon(hig::icon(
                if on {
                    gpui_kit_assets::IconName::SquareCheck
                } else {
                    gpui_kit_assets::IconName::Square
                },
                if on { hig::BLUE } else { MUTED },
                14.,
            ))
        };
        match f.kind {
            Space => {
                let mut colors = line();
                for color in [
                    "green", "amber", "red", "blue", "violet", "pink", "teal", "orange",
                ] {
                    let on = f.options["color"] == color;
                    colors = colors.child(
                        choice("color", color.into(), String::new(), on, cx)
                            .child(div().size(px(10.)).rounded_full().bg(tint(color)))
                            .when(on, |b| {
                                b.child(hig::icon(gpui_kit_assets::IconName::Check, TEXT, 12.))
                            })
                            .tooltip(color)
                            .accessibility_label(if on {
                                format!("{color}, selected")
                            } else {
                                color.to_owned()
                            }),
                    );
                }
                let mut personas = line().child(choice(
                    "persona_id",
                    "".into(),
                    "Default persona".into(),
                    f.options["persona_id"] == "",
                    cx,
                ));
                for p in &self.personas {
                    personas = personas.child(choice(
                        "persona_id",
                        p.id.clone(),
                        p.name.clone(),
                        f.options["persona_id"] == p.id,
                        cx,
                    ))
                }
                let mut connectors = line();
                for c in v.rows("connectors") {
                    connectors = connectors.child(choice(
                        "connector_ids",
                        s(c, "id").into(),
                        format!("{} · {}", s(c, "name"), s(c, "status")),
                        list(&f.options, "connector_ids").contains(&c["id"]),
                        cx,
                    ))
                }
                if v.data.contains_key("connectors") && v.rows("connectors").is_empty() {
                    connectors = connectors.child(hint("No connectors configured."))
                }
                body=body.child(hint("Color")).child(colors).child(hint("Assigned persona")).child(personas)
                    .child(hint("Connectors")).child(connectors)
                    .child(line().child(toggle("space_memory","Space memory",cx)).child(toggle("coordinator_enabled","Space Coordinator",cx)))
                    .child(hint("Space memory keeps what the assistant saves here separate from personal memory."));
                if f.options["coordinator_enabled"] == true {
                    let mut tiers = line().child(hint("Default tier"));
                    for tier in ["auto", "fast", "standard", "deep"] {
                        tiers = tiers.child(choice(
                            "coordinator_default_tier",
                            tier.into(),
                            tier.into(),
                            f.options["coordinator_default_tier"] == tier,
                            cx,
                        ))
                    }
                    let limit = num(&f.options, "coordinator_max_parallel");
                    let parallel = line()
                        .child(hint("Max parallel"))
                        .child(
                            choice(
                                "coordinator_max_parallel",
                                (limit - 1).to_string(),
                                "−".into(),
                                false,
                                cx,
                            )
                            .disabled(busy || limit <= 1),
                        )
                        .child(heading(limit.to_string()))
                        .child(
                            choice(
                                "coordinator_max_parallel",
                                (limit + 1).to_string(),
                                "+".into(),
                                false,
                                cx,
                            )
                            .disabled(busy || limit >= 16),
                        );
                    let cap = num(&f.options, "coordinator_thread_budget_tokens");
                    let mut budget = line().child(hint("Thread budget"));
                    let mut presets = vec![0, 50_000, 100_000, 250_000, 500_000];
                    if !presets.contains(&cap) {
                        presets.push(cap)
                    }
                    for n in presets {
                        let label = if n == 0 {
                            "No cap".into()
                        } else {
                            logic::sh_ws_spaces_format_tokens(n, true)
                        };
                        budget = budget.child(choice(
                            "coordinator_thread_budget_tokens",
                            n.to_string(),
                            label,
                            n == cap,
                            cx,
                        ));
                    }
                    body = body.child(tiers).child(parallel).child(budget)
                }
            }
            Repo => body = body.child(line().child(toggle("read_only", "Read only", cx))),
            Folder | PageLink => {
                body = body.child(line().child(toggle("pinned", "Pin to context", cx)))
            }
            _ => {}
        }
        if let Some(a) = &f.advanced {
            body = body.child(a.view(&f.options, busy, cx));
        }
        let actions = line()
            .child(
                button("cancel-space-form", "Cancel", cx, |this, w, cx| {
                    let v = &mut this.space_view;
                    v.form = None;
                    v.confirm = None;
                    v.error = None;
                    cx.notify();
                    w.focus(&this.focus, cx)
                })
                .disabled(busy),
            )
            .child(
                button(
                    "save-space-form",
                    if f.kind == Space && v.id.is_none() {
                        "Create space"
                    } else {
                        "Save"
                    },
                    cx,
                    |this, w, cx| this.submit_space_form(w, cx),
                )
                .primary()
                .disabled(busy),
            );
        body = body.child(actions);
        if f.kind == Space && v.id.is_some() {
            body = body.child(v.remove_control(
                v.path(),
                "Delete space",
                "Delete all sources, instructions and memories? Chats will move to Recent.",
                cx,
            ));
        }
        body
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    fn submit_fixture(
        &mut self,
        kind: Kind,
        original: Value,
        title: &'static str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.begin_form(kind, original, w, cx);
        let f = self.space_view.form.as_ref().unwrap();
        f.title.update(cx, |s, cx| s.set_value(title, w, cx));
        f.body.update(cx, |s, cx| {
            s.set_value("Check conversation history and follow-ups.", w, cx)
        });
        self.submit_space_form(w, cx);
    }
    pub(in crate::shell) fn check_spaces_step(
        &mut self,
        step: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let v = &self.space_view;
        if v.saving || !v.loading.is_empty() {
            return false;
        }
        assert!(v.failures.is_empty(), "step {step}: {:?}", v.failures);
        assert!(v.error.is_none(), "step {step}: {:?}", v.error);
        let id = v.id.clone();
        match step {
            0 => self.show_spaces(None, w, cx),
            1 => {
                assert_eq!(v.rows("spaces").len(), 1);
                w.render_to_image()
                    .unwrap()
                    .save("target/spaces.png")
                    .unwrap();
                self.submit_fixture(Space, Value::Null, "New space", w, cx)
            }
            2 => {
                assert_eq!(s(v.get("space"), "name"), "New space");
                self.submit_fixture(Space, v.get("space").clone(), "Design review", w, cx)
            }
            3 => {
                assert_eq!(s(v.get("space"), "name"), "Design review");
                self.load_space_tab(id, Tasks, w, cx)
            }
            4 => self.submit_fixture(Task, Value::Null, "Compare screenshots", w, cx),
            5 => {
                assert_eq!(v.rows("tasks").len(), 1);
                w.render_to_image()
                    .unwrap()
                    .save("target/tasks.png")
                    .unwrap();
                self.load_space_tab(id, SharedContext, w, cx);
            }
            6 => self.load_space_tab(id, Sources, w, cx),
            7 => self.submit_fixture(Text, Value::Null, "Release checklist", w, cx),
            8 => {
                if v.rows("sources").len() == 1 {
                    self.submit_source(id.unwrap(), "README.md".into(), w, cx);
                    return false;
                }
                assert_eq!(v.rows("sources").len(), 2);
                self.load_space_tab(id, Memory, w, cx)
            }
            9 => self.load_space_tab(id, Branches, w, cx),
            10 => self.load_space_tab(id, Settings, w, cx),
            11 => self.load_space_tab(id, Chats, w, cx),
            12 => {
                let draft = self.composer_page();
                assert_ne!(draft, SPACES);
                assert_eq!(self.pages[draft].space_id, id);
                if self.pages[draft]
                    .session
                    .as_ref()
                    .is_none_or(|s| !s.ready())
                {
                    return false;
                }
                self.pages[draft]
                    .editor
                    .update(cx, |s, cx| s.set_value("Check my space", w, cx));
                self.send(w, cx);
                assert_eq!(self.nav.current(), draft);
                assert!(!self.is_inline_draft(draft));
            }
            _ => unreachable!(),
        }
        true
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell) fn spaces_check(&self, w: &Window, cx: &mut Cx) {
        cx.spawn_in(w,async move|this,cx|{
            let mut step=0;
            let mut created=None;
            for _ in 0..350{
                cx.background_executor().timer(std::time::Duration::from_millis(125)).await;
                if this.update_in(cx,|ws,w,cx|{
                    let i=ws.nav.current();
                    let v=&ws.space_view;
                    if v.saving || !v.loading.is_empty() || ws.pages[i].mutating {return false;}
                    assert_eq!(v.error,None,"step {step}");
                    assert!(v.failures.is_empty(),"step {step} {:?}",v.failures);
                    assert_eq!(ws.pages[i].notice,None,"step {step}");
                    match step{
                        0=>ws.show_spaces(None,w,cx),
                        1=>ws.submit_fixture(Space,Value::Null,"Task lifecycle",w,cx),
                        2=>{
                            assert_eq!(s(v.get("space"),"name"),"Task lifecycle");
                            created=v.id.clone();
                            let page = ws.composer_page();
                            assert_ne!(page, SPACES);
                            ws.pages[page].editor.update(cx, |s,cx| s.set_value("Only in this space",w,cx));
                            ws.show_spaces(ws.default_space(),w,cx);
                            step=13;
                            return false;
                        }
                        13=>{
                            let page = ws.composer_page();
                            assert_ne!(page, SPACES);
                            assert!(ws.pages[page].editor.read(cx).value().is_empty());
                            ws.show_spaces(created.clone(),w,cx);
                        }
                        14=>{
                            let page = ws.composer_page();
                            assert_eq!(ws.pages[page].editor.read(cx).value().as_ref(),"Only in this space");
                            assert!(v.rows("chats").is_empty());
                            println!("Space drafts stayed separate without creating empty conversations.");
                            ws.load_space_tab(created.clone(),Tasks,w,cx);
                            step=3;
                            return false;
                        }
                        3=>ws.submit_fixture(Task,Value::Null,"Verify migration",w,cx),
                        4=>{
                            let task=v.rows("tasks")[0].clone();
                            ws.submit_fixture(Task,task,"Review chat parity",w,cx);
                        }
                        5|6=>{
                            let task=&v.rows("tasks")[0];
                            assert_eq!(task["title"],"Review chat parity");
                            assert_eq!(task["done"]==true,step==6);
                            ws.write_space(Method::PATCH,format!("{}/tasks/{}",v.path(),s(task,"id")),Some(json!({"done":step==5})),w,cx);
                        }
                        7=>{
                            let task=v.rows("tasks")[0].clone();
                            assert_ne!(task["done"],true);
                            ws.start_task_chat(&task,w,cx);
                        }
                        8=>{
                            let d=&ws.pages[i];
                            if d.session.as_ref().is_none_or(|s|!s.ready())||d.items.len()<2||d.extra["revision"].is_null(){return false;}
                            assert_eq!(d.space_id,created);
                            assert_eq!(d.items[0].body_md,"Review chat parity");
                            assert_eq!(d.existing.as_deref(),v.rows("tasks")[0]["chat_id"].as_str());
                            ws.change_chat(i,json!({"space_id":""}),w,cx);
                        }
                        9=>{
                            let d=&ws.pages[i];
                            assert!(d.space_id.is_none());
                            assert_eq!(d.items[0].body_md,"Review chat parity");
                            ws.pages[i].prompt=Some(crate::shell::actions::Prompt::Remove);
                            ws.confirm(i,w,cx);
                        }
                        10=>{
                            assert!(ws.pages[i].deleted);
                            ws.show_spaces(created.clone(),w,cx);
                        }
                        11=>{
                            assert_eq!(v.id,created);
                            assert_eq!(s(v.get("space"),"name"),"Task lifecycle");
                            ws.write_space(Method::DELETE,v.path(),None,w,cx);
                        }
                        12=>{
                            assert_eq!(v.id,None);
                            assert!(!ws.spaces.iter().any(|s|Some(&s.id)==created.as_ref()));
                            assert!(ws.pages.iter().any(|d| !d.deleted && d.space_id.is_none()
                                && d.editor.read(cx).value().as_ref()=="Only in this space"));
                            println!("Task edit, completion, reopen, linked chat, move and deletion passed.");
                            cx.quit();return true;
                        }
                        _=>unreachable!()
                    }
                    step+=1;false
                }).unwrap(){return;}
            }
            panic!("Task workflow timeout at step {step}");
        }).detach();
    }
}
