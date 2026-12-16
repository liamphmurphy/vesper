use super::*;
use vesper_client_chat::chat::selection::*;

impl Workspace {
    pub(in crate::shell) fn inspect_resource(
        &mut self,
        title: &str,
        path: String,
        w: &mut Window,
        cx: &mut Cx,
        then: impl FnOnce(&mut Workspace, Value, &mut Window, &mut Cx) + 'static,
    ) {
        self.show_sheet(Sheet::new(title, "Loading…"), w, cx);
        self.sheet_request(Method::GET, path, None, w, cx, then)
    }
    pub(in crate::shell) fn result_sheet(
        &mut self,
        title: &str,
        detail: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.show_sheet(Sheet::new(title, detail), w, cx)
    }
    pub(in crate::shell) fn message_actions(
        &mut self,
        i: usize,
        n: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.selected_message_actions(i, n, None, w, cx)
    }
    fn prepare_excerpt(
        &mut self,
        i: usize,
        selected: bool,
        text: String,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let d = &self.pages[i];
        let draft = d.editor.read(cx).value().to_string();
        if !selected || draft.is_empty() || d.editing || d.pasting > 0 {
            return self.prepare_prompt(i, text, w, cx);
        }
        d.editor.update(cx, |e, cx| {
            e.set_value(format!("{draft}\n\n{text}"), w, cx);
            e.focus(w, cx)
        });
        self.close_sheet(cx);
        Ok(())
    }
    pub(in crate::shell) fn selected_message_actions(
        &mut self,
        i: usize,
        n: usize,
        excerpt: Option<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let d = &self.pages[i];
        let (Some(chat), Some(m)) = (d.existing.clone(), d.items.get(n)) else {
            return;
        };
        let id = m.id.clone();
        let persona = d.persona.clone().or_else(|| d.options.persona.clone());
        let space = d.space_id.clone();
        let speaker = d.page.messages.get(n).map(|m| m.author.clone());
        let selected = excerpt.is_some();
        let text = excerpt.unwrap_or_else(|| m.body_md.clone());
        let source = format!("/chat/{chat}#message-{id}");
        let clip = source.clone();
        let anchor = id.clone();
        let thread = chat.clone();
        let template_persona = persona.clone();
        let template_space = space.clone();
        let mut sh=Sheet::new("Message actions","Select a sentence to use just that text. Drafts wait for you to send.").passage(text.clone(),w,cx)
            .action("Quote",move|s,f,w,cx|s.prepare_excerpt(i,selected,format!("{}\n[Source]({source})\n",cc_chat_selection_quote_prompt(required(&f[0])?.into(),speaker.clone(),None)),w,cx))
            .action("Explain",move|s,f,w,cx|s.prepare_excerpt(i,selected,cc_chat_selection_explain_prompt(required(&f[0])?.into()),w,cx))
            .action("Thread…",move |s,f,w,cx|{
                let chat=thread.clone();let anchor=anchor.clone();
                let sh=Sheet::new("New thread","Attached to this message").area("Question",cc_chat_selection_thread_prefill(required(&f[0])?.into()),w,cx)
                .action("Start thread",move|s,f,w,cx|{
                    s.sheet_request(Method::POST,format!("/api/v1/chats/{chat}/asides"),Some(json!({"body":required(&f[0])?,"anchor_message_id":anchor})),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.show_threads(w,cx)});Ok(())
                });s.show_sheet(sh,w,cx);Ok(())
            }).action("Clip…",move|s,f,w,cx|{
                let md=format!("{}\n\n[Source message]({clip})",required(&f[0])?);
                let sh=Sheet::new("Clip to Knowledge","Includes a link to the original message.").line("Title","",w,cx).area("Excerpt",md,w,cx)
                .action("Save clip",|s,f,w,cx|{let title=required(&f[0])?;s.sheet_request(Method::POST,"/api/v1/knowledge/pages".into(),Some(json!({"title":title,"path":title,"body_md":required(&f[1])?})),w,cx,|s,v,w,cx|{s.close_sheet(cx);s.open_note(string(&v,"id"),w,cx)});Ok(())});s.show_sheet(sh,w,cx);Ok(())
            }).action("Schedule…",move|s,f,w,cx|{
                let seed=json!({"name":"Recurring message","instructions":required(&f[0])?,"chat_id":chat,"persona_id":persona,"space_id":space});
                s.sheet_request(Method::GET,"/api/v1/scheduled-tasks".into(),None,w,cx,move|s,v,w,cx|{
                    let task=array(&v,"tasks").iter().find(|t|t["chat_id"]==seed["chat_id"]).cloned().unwrap_or(seed);
                    let attached=field(&task,"id");
                    s.close_sheet(cx);s.open_page(pages::Destination::Scheduled,attached,w,cx);
                    if !attached.is_empty(){return}
                    if s.hub.tools.form.is_none(){s.task_form(task,w,cx)}
                });Ok(())
            }).action("Save template…",move|s,f,w,cx|{
                let persona=template_persona.clone();let space=template_space.clone();
                let mut scopes=vec!["Workspace"];if persona.is_some(){scopes.push("Persona")}
                if space.is_some(){scopes.push("Space")}
                let sh=Sheet::new("Save prompt template","Use {{input}} for a placeholder. Insert from the composer with /slug.")
                .line("Title","",w,cx).line("Slash command","",w,cx).area("Prompt",required(&f[0])?,w,cx).pick("Scope",&scopes,"Workspace")
                .action("Save template",move|s,f,w,cx|{
                    let body=json!({"title":required(&f[0])?,"slug":required(f[1].trim_start_matches('/'))?,"body":required(&f[2])?,"persona_id":if f[3]=="Persona"{persona.as_ref()}else{None},"space_id":if f[3]=="Space"{space.as_ref()}else{None}});
                    s.sheet_request(Method::POST,"/api/v1/prompt-templates".into(),Some(body),w,cx,|s,_,w,cx|s.result_sheet("Template saved","Available in the chosen scope.",w,cx));Ok(())
                });s.show_sheet(sh,w,cx);Ok(())
            });
        let mut urls = Vec::new();
        if m.role == "assistant" {
            collect_links(&Value::String(text), &mut urls);
        }
        if !urls.is_empty() {
            sh = sh.action("Save link…", move |s, _, w, cx| {
                let id = id.clone();
                let sh = Sheet::new("Save to Library", "Keep a reference to this message.")
                    .choices(
                        "Links",
                        urls.iter().map(|u| (u.clone(), u.clone())).collect(),
                        vec![urls[0].clone()],
                        false,
                    )
                    .action("Save link", move |s, f, w, cx| {
                        s.sheet_request(
                            Method::POST,
                            "/api/v1/library/links".into(),
                            Some(json!({"message_id":id,"url":required(&f[0])?})),
                            w,
                            cx,
                            |s, _, w, cx| {
                                s.result_sheet(
                                    "Saved to Library",
                                    "Find this link under Links.",
                                    w,
                                    cx,
                                )
                            },
                        );
                        Ok(())
                    });
                s.show_sheet(sh, w, cx);
                Ok(())
            });
        }
        self.show_sheet(sh, w, cx)
    }
    pub(in crate::shell) fn capture_eval(
        &mut self,
        i: usize,
        n: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let d = &self.pages[i];
        let Some(chat) = d.existing.clone() else {
            return;
        };
        let Some(seq) = d.meta.get(n).and_then(|v| v["seq"].as_i64()) else {
            return self.result_sheet(
                "Cannot capture",
                "Refresh the conversation to load the message sequence.",
                w,
                cx,
            );
        };
        self.inspect_resource("Promote to Eval","/api/v1/evals/suites".into(),w,cx,move|s,v,w,cx|{
            let mut suites=vec![("new".into(),"New suite".into())];
            suites.extend(array(&v,"suites").iter().map(|x|(string(x,"id"),string(x,"name"))));
            let sh=Sheet::new("Promote to Eval",format!("Capture message {seq} and its prompt. Earlier cases stay in place.")).choices("Suite",suites,vec!["new".into()],false)
            .line("New suite name","Chat regressions",w,cx).line("Case name","",w,cx).line("Must contain","",w,cx).line("Must exclude","",w,cx)
            .action("Capture",move|s,f,w,cx|{
                let assertions:Vec<_>=["contains","not_contains"].into_iter().zip(&f[3..]).filter(|(_,v)|!v.trim().is_empty()).map(|(kind,v)|json!({"kind":kind,"value":v.trim(),"weight":1.0})).collect();
                let data=json!({"chat_id":chat,"message_seq":seq,"name":required(&f[2])?,"assertions":assertions});
                if f[0]=="new"{s.sheet_request(Method::POST,"/api/v1/evals/suites".into(),Some(json!({"name":required(&f[1])?,"cases":[]})),w,cx,move|s,v,w,cx|{let id=string(&v,"id");if let Some(sh)=&mut s.hub.tools.sheet{sh.set_choice(0,id.clone(),string(&v,"name"))}s.capture_case(id,data,w,cx)})}
                else{s.capture_case(f[0].clone(),data,w,cx)} Ok(())
            });s.show_sheet(sh,w,cx)
        })
    }
    fn capture_case(&mut self, id: String, data: Value, w: &mut Window, cx: &mut Cx) {
        if !valid(&id) {
            return self.sheet_error("Missing suite ID.", cx);
        }
        self.sheet_request(
            Method::POST,
            format!("/api/v1/evals/suites/{id}/capture-chat"),
            Some(data),
            w,
            cx,
            move |s, _, w, cx| {
                s.close_sheet(cx);
                s.open_page(pages::Destination::Evals, &id, w, cx)
            },
        )
    }
    pub(in crate::shell) fn related_items(
        &mut self,
        kind: &'static str,
        id: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.inspect_resource(
            "Related",
            format!("/api/v1/search/related?kind={kind}&id={id}"),
            w,
            cx,
            move |s, v, w, cx| {
                let rows = array(&v, "results").to_vec();
                let opts = rows
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        (
                            i.to_string(),
                            format!("{} · {}", field(v, "kind"), field(v, "title")),
                        )
                    })
                    .collect();
                let mut sh = Sheet::new(
                    "Related",
                    if rows.is_empty() {
                        "No related items yet."
                    } else {
                        "Select a result to change how it appears in context."
                    },
                );
                if !rows.is_empty() {
                    let mut scopes = vec!["Everywhere"];
                    if kind == "chat" {
                        scopes.insert(0, "This chat")
                    }
                    sh = sh
                        .choices("Results", opts, vec![], false)
                        .pick("Scope", &scopes, scopes[0])
                        .pick("Preference", &["pin", "mute", "reset"], "pin")
                        .action("Apply", move |s, f, w, cx| {
                            let item = f[0]
                                .parse::<usize>()
                                .ok()
                                .and_then(|i| rows.get(i))
                                .ok_or("Choose a result.")?;
                            let k = field(item, "kind");
                            let key = field(item, "id");
                            if !valid(k) || !valid(key) {
                                return Err("Missing item ID.".into());
                            }
                            let chat = (f[1] == "This chat").then_some(&id);
                            let path = "/api/v1/search/context-preferences";
                            let (m, path, body) = if f[2] == "reset" {
                                (
                                    Method::DELETE,
                                    format!(
                                        "{path}?kind={k}&id={key}{}",
                                        chat.map(|c| format!("&chat_id={c}")).unwrap_or_default()
                                    ),
                                    None,
                                )
                            } else {
                                (
                                    Method::PUT,
                                    path.into(),
                                    Some(json!({"kind":k,"id":key,"mode":f[2],"chat_id":chat})),
                                )
                            };
                            s.sheet_request(m, path, body, w, cx, |s, _, w, cx| {
                                s.result_sheet(
                                    "Context preference saved",
                                    "Applies to future retrievals.",
                                    w,
                                    cx,
                                )
                            });
                            Ok(())
                        });
                }
                s.show_sheet(sh, w, cx)
            },
        )
    }
    pub(super) fn music_jobs(&mut self, chat: String, w: &mut Window, cx: &mut Cx) {
        self.inspect_resource("Music",format!("/api/v1/chats/{chat}/audio"),w,cx,move|s,v,w,cx|{
            let start=chat.clone();
            let refresh=chat.clone();
            let mut sh=Sheet::new("Music","Generated audio stays in this chat. Refresh to see progress.")
                .line("Title","",w,cx)
                .area("Describe the music","",w,cx)
                .pick("Length",&["clip","full"],"clip")
                .pick("Vocals",&["Instrumental","Vocals"],"Instrumental")
                .action("Generate",move|s,f,w,cx|{
                    let chat=start.clone();
                    let data=json!({"title":f[0],"prompt":required(&f[1])?,"length":f[2],"instrumental":f[3]=="Instrumental"});
                    s.sheet_request(Method::POST,format!("/api/v1/chats/{chat}/music"),Some(data),w,cx,move|s,_,w,cx|s.music_jobs(chat,w,cx));
                    Ok(())
                })
                .action("Refresh",move|s,_,w,cx|{s.music_jobs(refresh.clone(),w,cx);Ok(())});
            for job in array(&v,"audio").iter().rev().filter(|x|x["source_kind"]=="music"){
                let chat=chat.clone();
                let id=string(job,"id");
                let name=field(job,"title");
                let state=field(job,"state");
                if !valid(&id){continue}
                if matches!(state,"running"|"queued"|"pending"|"generating"){
                    let status=format!("{name} · {} · {}%",field(job,"stage"),job["percent"].as_i64().unwrap_or_default());
                    sh=sh.action(format!("Stop {status}"),move|s,_,w,cx|{
                        let chat=chat.clone();
                        s.sheet_request(Method::POST,format!("/api/v1/chats/{chat}/audio/{id}/stop"),None,w,cx,move|s,_,w,cx|s.music_jobs(chat,w,cx));Ok(())
                    });
                }else if state=="done"{
                    #[cfg(target_os="macos")]
                    {sh=sh.action(format!("Play {name}"),move|s,_,w,cx|{
                        s.close_sheet(cx);s.play_chat_media(chat.clone(),id.clone(),false,w,cx);Ok(())
                    });}
                }else{
                    sh=sh.line(name,format!("{state} · {}",field(job,"error")),w,cx);
                }
            }
            s.show_sheet(sh,w,cx)
        })
    }
}
fn collect_links(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(t) => {
            for token in t.split(|c: char| c.is_whitespace() || "<>([])\"".contains(c)) {
                let url = token.trim_end_matches(['.', ',', ';']);
                if url.starts_with("https://") || url.starts_with("http://") {
                    let url = url.to_string();
                    if !out.contains(&url) {
                        out.push(url)
                    }
                }
            }
        }
        Value::Array(a) => {
            for v in a {
                collect_links(v, out)
            }
        }
        Value::Object(o) => {
            for v in o.values() {
                collect_links(v, out)
            }
        }
        _ => {}
    }
}
