use super::*;
use vesper_app_core::api::parse_chat_summary;
use vesper_client_chat::chat::composer_commands::{
    CcChatRoundtableResolution, cc_chat_composer_roundtable_build_selected,
};

impl Workspace {
    pub(in crate::shell) fn fork_at(&mut self, i: usize, n: usize, w: &mut Window, cx: &mut Cx) {
        let d = &self.pages[i];
        let (Some(chat), Some(m)) = (&d.existing, d.items.get(n)) else {
            return;
        };
        self.fork_dialog(
            chat.clone(),
            m.id.clone(),
            d.page.title.clone(),
            &d.meta.get(n).cloned().unwrap_or_default(),
            w,
            cx,
        )
    }
    fn fork_dialog(
        &mut self,
        chat: String,
        id: String,
        title: String,
        meta: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let revision = ["git_commit_sha", "git_branch"]
            .iter()
            .find_map(|k| meta[*k].as_str().filter(|x| !x.is_empty()));
        let repo =
            revision.is_some() || self.pages[self.nav.current()].extra["repo_url"].is_string();
        let mut sh = Sheet::new(
            "Fork conversation",
            format!(
                "Start an independent chat through this message.{}",
                revision
                    .map(|v| format!("\nRepository source · {v}"))
                    .unwrap_or_default()
            ),
        )
        .line("Title", format!("Fork of {title}"), w, cx);
        if repo {
            sh = sh
                .pick(
                    "Include code",
                    &["Conversation only", "Create branch"],
                    if revision.is_some() {
                        "Create branch"
                    } else {
                        "Conversation only"
                    },
                )
                .line("Branch name · optional", "", w, cx)
        }
        self.show_sheet(
            sh.action("Fork", move |s, f, w, cx| {
                let branch = f.get(1).is_some_and(|v| v == "Create branch");
                let mut body =
                    json!({"message_id":id,"title":required(&f[0])?,"branch_repo":branch});
                if branch && !f[2].trim().is_empty() {
                    body["branch_name"] = json!(f[2].trim())
                }
                s.sheet_request(
                    Method::POST,
                    format!("/api/v1/chats/{chat}/fork"),
                    Some(body),
                    w,
                    cx,
                    |s, v, w, cx| {
                        s.close_sheet(cx);
                        if let Some(chat) = parse_chat_summary(v.get("chat").unwrap_or(&v).clone())
                        {
                            s.open_server_chat(chat, w, cx)
                        } else {
                            s.pages[s.nav.current()].notice =
                                Some("Fork created. Refresh Chats to open it.".into())
                        }
                    },
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
    pub(in crate::shell) fn thread_actions(
        &mut self,
        thread: Value,
        replies: Vec<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let d = &self.pages[self.nav.current()];
        let Some(chat) = d.existing.clone() else {
            return;
        };
        let question = replies
            .iter()
            .find(|m| m["role"] == "user")
            .map(|m| string(m, "body_md"))
            .unwrap_or_default();
        let mut sh = Sheet::new("Continue this thread", question.clone());
        if thread["state"] != "running"
            && let Some(m) = replies
                .iter()
                .rev()
                .find(|m| m["role"] == "assistant" && valid(field(m, "id")))
                .cloned()
        {
            sh = sh.action("Fork into new chat…", move |s, _, w, cx| {
                s.fork_dialog(
                    string(&thread, "id"),
                    string(&m, "id"),
                    string(&thread, "title"),
                    &m,
                    w,
                    cx,
                );
                Ok(())
            })
        }
        if !question.trim().is_empty()
            && !d.archived
            && !d.deleted
            && !d.mutating
            && d.extra["parent_chat_id"].is_null()
            && d.session.as_ref().is_some_and(|session| session.busy)
        {
            for (name, route) in [
                ("Queue question", "followups"),
                ("Steer active turn", "steer"),
            ] {
                let path = format!("/api/v1/chats/{chat}/{route}");
                let body = json!({"body":question});
                let parent = chat.clone();
                sh = sh.action(name, move |s, _, w, cx| {
                    let d = &s.pages[s.nav.current()];
                    if d.existing.as_ref() != Some(&parent)
                        || d.archived
                        || d.deleted
                        || !d.session.as_ref().is_some_and(|session| session.busy)
                    {
                        return Err("The active turn ended. Reopen the thread to continue.".into());
                    }
                    s.sheet_request(
                        Method::POST,
                        path.clone(),
                        Some(body.clone()),
                        w,
                        cx,
                        |s, _, w, cx| {
                            s.close_sheet(cx);
                            s.refresh_context(s.nav.current(), w, cx)
                        },
                    );
                    Ok(())
                })
            }
        }
        self.show_sheet(sh, w, cx)
    }
    pub(in crate::shell) fn second_opinion(
        &mut self,
        i: usize,
        n: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let d = &self.pages[i];
        let Some(chat) = d.existing.clone() else {
            return;
        };
        let anchor = n.and_then(|n| d.items.get(n)).map(|m| m.id.clone());
        let mut models = vec![];
        for g in self
            .models
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["available"] == true)
        {
            for m in array(g, "models") {
                models.push((
                    string(g, "harness"),
                    string(m, "id"),
                    format!(
                        "{} · {}",
                        field(g, "label"),
                        m["label"].as_str().unwrap_or(field(m, "id"))
                    ),
                ))
            }
        }
        let opts = models
            .iter()
            .enumerate()
            .map(|(i, m)| (i.to_string(), m.2.clone()))
            .collect();
        let sh = Sheet::new(
            "Second opinion",
            "Ask another model in a separate thread. Your main chat keeps its model.",
        )
        .choices("Available models", opts, vec![], false)
        .area(
            if anchor.is_some() {
                "Additional question · optional"
            } else {
                "Question"
            },
            "",
            w,
            cx,
        );
        self.show_sheet(
            sh.action("Ask", move |s, f, w, cx| {
                let (h, m, _) = f[0].parse::<usize>().ok().and_then(|i| models.get(i)).ok_or("Choose a connected model.")?;
                if anchor.is_none() {
                    required(&f[1])?;
                }
                let body = json!({"body":f[1],"anchor_message_id":anchor,"second_opinion":true,"model":m,"harness":h});
                s.sheet_request(Method::POST, format!("/api/v1/chats/{chat}/asides"), Some(body), w, cx, |s, _, w, cx| {
                    s.close_sheet(cx);
                    s.show_threads(w, cx)
                });
                Ok(())
            }),
            w,
            cx,
        )
    }
    pub(in crate::shell) fn prepare_prompt(
        &mut self,
        i: usize,
        text: String,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let d = &self.pages[i];
        if !d.editor.read(cx).value().is_empty() || d.editing || d.pasting > 0 {
            return Err("Finish your current draft first.".into());
        }
        d.editor.update(cx, |e, cx| {
            e.set_value(text, w, cx);
            e.focus(w, cx)
        });
        self.close_sheet(cx);
        Ok(())
    }
    fn participants(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let d = &self.pages[i];
        let Some(chat) = d.existing.clone() else {
            return;
        };
        let members = array(&d.extra, "participants");
        let options: Vec<_> = self
            .personas
            .iter()
            .filter(|p| !self.hidden_personas.contains(&p.id))
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let selected = members.iter().map(|m| string(m, "id")).collect();
        let roster = members
            .iter()
            .map(|m| field(m, "name"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut sh = Sheet::new(
            "Participants",
            format!(
                "In this chat · {roster}\nNext speaker · {}",
                field(&d.extra["speaker"], "name")
            ),
        )
        .choices(
            "Select one to manage, or several for a roundtable",
            options.clone(),
            selected,
            true,
        )
        .area("Roundtable topic", "", w, cx)
        .action("Draft roundtable", move |s, f, w, cx| {
            let names = options
                .iter()
                .filter(|(id, _)| f[0].lines().any(|v| v == id))
                .map(|v| v.1.clone())
                .collect();
            match cc_chat_composer_roundtable_build_selected(names, f[1].clone()) {
                CcChatRoundtableResolution::Error { message } => Err(message),
                CcChatRoundtableResolution::Prompt { text } => s.prepare_prompt(i, text, w, cx),
            }
        });
        for (name, method) in [
            ("Add", Method::POST),
            ("Remove", Method::DELETE),
            ("Speak next", Method::PUT),
        ] {
            let base = format!("/api/v1/chats/{chat}");
            sh = sh.action(name, move |s, f, w, cx| {
                let id = &f[0];
                if !valid(id) {
                    return Err("Select exactly one persona.".into());
                }
                let (path, body) = match method {
                    Method::DELETE => (format!("{base}/participants/{id}"), None),
                    Method::PUT => (format!("{base}/speaker"), Some(json!({"persona_id":id}))),
                    _ => (
                        format!("{base}/participants"),
                        Some(json!({"persona_id":id})),
                    ),
                };
                s.sheet_request(method.clone(), path, body, w, cx, move |s, v, w, cx| {
                    if v["id"].is_string() {
                        s.pages[i].extra = v;
                        s.participants(i, w, cx)
                    } else {
                        s.close_sheet(cx)
                    }
                    s.refresh_context(i, w, cx)
                });
                Ok(())
            })
        }
        self.show_sheet(sh, w, cx)
    }
    pub(in crate::shell) fn chat_workflow(
        &mut self,
        i: usize,
        action: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        match action {
            "Participants and roundtable…" => self.participants(i, w, cx),
            "Second opinion…" => self.second_opinion(i, None, w, cx),
            "Related…" => {
                if let Some(id) = self.pages[i].existing.clone() {
                    self.related_items("chat", id, w, cx)
                }
            }
            "Music…" => {
                if let Some(id) = self.pages[i].existing.clone() {
                    self.music_jobs(id, w, cx)
                }
            }
            "Restore checkpoint…" => self.checkpoints(i, w, cx),
            _ => self.share_chat(i, None, w, cx),
        }
    }
}
impl Workspace {
    pub(in crate::shell) fn welcome_setup(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        self.show_sheet(
            Sheet::new("Welcome to Vesper", "Checking your profile…"),
            w,
            cx,
        );
        self.sheet_request(
            Method::GET,
            "/api/v1/me".into(),
            None,
            w,
            cx,
            move |s, me, w, cx| {
                if !me["onboarded_at"].is_null() {
                    return s.connect_step(i, w, cx);
                }
                let sh = Sheet::new(
                    "Welcome to Vesper",
                    "Start with your profile. Your draft stays in this tab.",
                )
                .line("Name", field(&me, "name"), w, cx)
                .line("Role · optional", field(&me, "role_title"), w, cx)
                .action("Save and continue", move |s, f, w, cx| {
                    let name = required(&f[0])?.to_owned();
                    s.sheet_request(
                        Method::PATCH,
                        "/api/v1/me".into(),
                        Some(json!({"name":name,"role_title":f[1]})),
                        w,
                        cx,
                        move |s, _, w, cx| {
                            s.account.name = name;
                            s.connect_step(i, w, cx)
                        },
                    );
                    Ok(())
                })
                .action("Skip profile", move |s, _, w, cx| {
                    s.connect_step(i, w, cx);
                    Ok(())
                });
                s.show_sheet(sh, w, cx)
            },
        )
    }
    fn connect_step(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let detail = if self.account.server.is_empty() {
            "Verify your existing sign-in or connect a new provider.".into()
        } else {
            format!(
                "Verify an existing sign-in or save a credential to {}.",
                self.account.server
            )
        };
        let sh = Sheet::new("Connect a model", detail)
            .choices("Provider", vec![("claude-code".into(), "Claude Code".into()), ("codex".into(), "Codex".into()), ("antigravity".into(), "Antigravity".into())], vec![], false)
            .pick("Connection", &["Existing login", "API key", "Subscription"], "Existing login")
            .secret("Credential · leave blank for existing login", w, cx)
            .action("Verify", move |s, f, w, cx| {
                let harness = required(&f[0])?;
                let body = if f[1] == "Existing login" { None } else { Some(json!({"kind":if f[1]=="API key"{"api_key"}else{"subscription"},"credential":required(&f[2])?})) };
                s.sheet_request(Method::POST, format!("/api/v1/harness/{harness}/verify"), body, w, cx, move |s, v, w, cx| {
                    if v["ok"] != true {
                        return s.sheet_error(v["error"].as_str().unwrap_or("Still checking. Verify again shortly."), cx);
                    }
                    let count = array(&v, "models").len();
                    s.sheet_request(Method::GET, "/api/v1/chat-models".into(), None, w, cx, move |s, v, w, cx| {
                        s.models = v;
                        s.welcome_finish(i, count, w, cx)
                    })
                });
                Ok(())
            })
            .action("Credentials settings", |s, _, w, cx| {
                s.close_sheet(cx);
                s.hub_open("/settings/secrets", w, cx);
                Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
    fn welcome_finish(&mut self, i: usize, count: usize, w: &mut Window, cx: &mut Cx) {
        let options = self
            .personas
            .iter()
            .filter(|p| !self.hidden_personas.contains(&p.id))
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let sh = Sheet::new("Ready for your first message", format!("Verified {count} models. Try @ to include a persona or / for commands. Review requests in Mission Control."))
            .choices("Persona", options, self.default_persona.clone().into_iter().collect(), false)
            .action("Continue to chat", move |s, f, w, cx| {
                let id = f[0].clone();
                s.sheet_request(Method::POST, "/api/v1/me/onboarding/complete".into(), None, w, cx, move |s, _, w, cx| {
                    s.account.needs_setup = false;
                    s.close_sheet(cx);
                    if valid(&id) {
                        s.pages[i].options.persona = Some(id);
                        s.refresh_speaker(i, w, cx)
                    }
                    s.pages[i].editor.update(cx, |e, cx| e.focus(w, cx))
                });
                Ok(())
            });
        self.show_sheet(sh, w, cx)
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell::hub) fn workflow_fixture(
        &mut self,
        name: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let i = self.nav.current();
        match name {
            "fork" => self.fork_dialog(
                "demo".into(),
                "message".into(),
                "Release planning".into(),
                &json!({"git_commit_sha":"b9cb02b"}),
                w,
                cx,
            ),
            "welcome" => self.connect_step(i, w, cx),
            "slides" => self.slide_format(w, cx),
            "apps" => self.create_custom_app(w, cx),
            "designs" => self.organize_design(w, cx),
            "export" => self.export_studio("Release planning".into(), w, cx),
            "new-module" => {
                for (id, name) in [("judy", "Judy"), ("iris", "Iris")] {
                    if let Ok(p) = serde_json::from_value(json!({"id":id,"name":name})) {
                        self.personas.push(p)
                    }
                }
                self.new_module(w, cx)
            }
            _ => {}
        }
    }
}
