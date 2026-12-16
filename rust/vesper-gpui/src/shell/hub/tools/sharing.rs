use super::*;
use crate::live::{Client, Transcript};
use vesper_client_chat::chat::keyboard_export::*;

async fn read(client: &Client, path: String) -> Result<Value, &'static str> {
    client
        .request(Method::GET, path, None)
        .recv()
        .await
        .map_err(|_| "Session closed")?
}
async fn transcript(
    client: &Client,
    chat: &str,
    title: String,
    traces: bool,
) -> Result<String, &'static str> {
    let mut before = u64::MAX;
    let mut pages = vec![];
    loop {
        let mut path = format!("/api/v1/chats/{chat}/messages?limit=200");
        if before != u64::MAX {
            path.push_str(&format!("&before={before}"))
        }
        let page = Transcript::parse(&read(client, path).await?)?;
        let more = page.more;
        if more {
            before = page
                .meta
                .first()
                .and_then(|m| m["seq"].as_u64())
                .filter(|v| *v < before)
                .ok_or("Cannot load earlier messages")?
        }
        pages.push(page.meta);
        if !more {
            break;
        }
    }
    let mut rows: Vec<_> = pages.into_iter().rev().flatten().collect();
    let mut steps = HashMap::new();
    if traces {
        for m in &rows {
            let run = field(m, "run_id");
            if !valid(run) || steps.contains_key(run) {
                continue;
            }
            let mut history = crate::shell::activity::ExportRun::default();
            loop {
                let last = history.cursor;
                let data = read(client, format!("/api/v1/runs/{run}?after={last}")).await?;
                history.ingest(&data);
                if array(&data, "events").len() < 1000 || history.cursor == last {
                    break;
                }
            }
            steps.insert(run.to_string(), history.turns);
        }
    }
    let mut messages = vec![];
    while let Some(m) = rows.pop() {
        let assistant = m["role"] == "assistant";
        let calls = if assistant {
            steps
                .get_mut(field(&m, "run_id"))
                .and_then(|r| r.remove(&m["turn_seq"].as_u64()?))
        } else {
            None
        };
        messages.push(CcChatExportMessageInput {
            speaker: m["persona"]["name"]
                .as_str()
                .or(m["persona_name"].as_str())
                .unwrap_or(if assistant {
                    "Assistant"
                } else {
                    field(&m, "role")
                })
                .into(),
            is_assistant: assistant,
            model: m["model"].as_str().map(str::to_string),
            body_md: m["body_md"].as_str().unwrap_or(field(&m, "body")).into(),
            attachment_filenames: array(&m, "attachments")
                .iter()
                .map(|a| string(a, "filename"))
                .collect(),
            tool_steps: calls
                .unwrap_or_default()
                .iter()
                .map(|c| CcChatExportStepInput {
                    title: c.description(),
                    is_failed: c.done == Some(false),
                })
                .collect(),
        })
    }
    messages.reverse();
    Ok(cc_chat_export_markdown(CcChatExportDocumentInput {
        title,
        persona_name: String::new(),
        space_name: None,
        model: String::new(),
        messages,
    }))
}
impl Workspace {
    pub(in crate::shell) fn share_chat(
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
        let title = d.page.title.clone();
        let single = n.and_then(|n| d.items.get(n)).map(|m| m.body_md.clone());
        let mut sh = Sheet::new(
            if single.is_some() {
                "Save message to Knowledge"
            } else {
                "Share conversation"
            },
            "Tool traces are excluded by default. Review the destination before including them.",
        )
        .line("Title", title.clone(), w, cx)
        .line("Knowledge folder · optional", "", w, cx);
        if single.is_none() {
            sh = sh.pick(
                "Contents",
                &["Transcript", "Include tool traces"],
                "Transcript",
            )
        }
        for output in ["Save to Knowledge", "Markdown…", "PDF…"] {
            let single = single.clone();
            let chat = chat.clone();
            sh = sh.action(output, move |s, f, w, cx| {
                let title = required(&f[0])?.to_owned();
                let folder = f[1].trim_matches('/').to_owned();
                let traces = f.get(2).is_some_and(|x| x == "Include tool traces");
                let client = s.client.clone().ok_or("Sign in to share this chat.")?;
                let epoch = s.account.epoch;
                let chat = chat.clone();
                let single = single.clone();
                let active=s.hub.tools.sheet.as_mut().unwrap();
                active.busy=true;
                let token=active.token.clone();
                cx.spawn_in(w, async move |this, cx| {
                    let result = if let Some(md) = single { Ok(md) } else { transcript(&client, &chat, title.clone(), traces).await };
                    let _ = this.update_in(cx, |s, w, cx| {
                        if epoch != s.account.epoch {
                            return;
                        }
                        let Some(sheet) = s.hub.tools.sheet.as_mut().filter(|x|Rc::ptr_eq(&x.token,&token)) else { return };
                        sheet.busy = false;
                        let md = match result {
                            Ok(md) => md,
                            Err(e) => return s.sheet_error(e, cx),
                        };
                        match output {
                            "Markdown…" => {
                                s.close_sheet(cx);
                                s.export_artwork(format!("{title}.md"), md.into_bytes(), w, cx)
                            }
                            "PDF…" => {
                                s.close_sheet(cx);
                                s.print_source(title, md, w, cx)
                            }
                            _ => {
                                let path = if folder.is_empty() { title.clone() } else { format!("{folder}/{title}") };
                                let body = json!({"title":title,"path":path,"body_md":format!("{md}\n\n[Source conversation](/chat/{chat})")});
                                s.sheet_request(Method::POST, "/api/v1/knowledge/pages".into(), Some(body), w, cx, |s, v, w, cx| {
                                    s.close_sheet(cx);
                                    if valid(field(&v, "id")) {
                                        s.open_note(string(&v, "id"), w, cx)
                                    }
                                })
                            }
                        }
                    });
                })
                .detach();
                Ok(())
            })
        }
        if n.is_none() {
            sh = sh.action("Draft summary request", move |s, _, w, cx| {
                s.prepare_prompt(
                    i,
                    cc_chat_export_summarize_to_knowledge_prompt(title.clone()),
                    w,
                    cx,
                )
            })
        }
        self.show_sheet(sh, w, cx)
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
async fn transcript_orders_pages_and_omits_traces_until_requested(cx: &mut TestAppContext) {
    let client = cx.update(|cx| {
        crate::live::settings_fixture(cx, |method, path, _| {
            assert_eq!(method, Method::GET);
            match path {
                "/api/v1/chats/chat/messages?limit=200" => json!({"has_more":true,"messages":[
                    {"id":"b","seq":2,"turn_seq":1,"role":"assistant","run_id":"r","body_md":"```rs\nfn main() {}\n```"}
                ]}),
                "/api/v1/chats/chat/messages?limit=200&before=2" => json!({"messages":[{"id":"a","seq":1,"role":"user","body_md":"First prompt"}]}),
                "/api/v1/runs/r?after=0" => json!({"events":[
                {"seq":1,"turn_seq":1,"type":"tool_call","payload":{"id":"a","tool":"ExtraStep"}},
                {"seq":2,"turn_seq":1,"type":"tool_result","payload":{"id":"a"}}]}),
                _ => panic!("Unexpected request {path}"),
            }
        })
    });
    for traces in [false, true] {
        let text = transcript(&client, "chat", "Export".into(), traces)
            .await
            .unwrap();
        assert!(text.find("First prompt").unwrap() < text.find("```rs").unwrap());
        assert_eq!(text.contains("ExtraStep"), traces);
    }
}
