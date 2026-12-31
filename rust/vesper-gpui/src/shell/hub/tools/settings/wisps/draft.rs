//! Share the same retry and account handling for errands and replacement art.
use super::*;
use std::cell::RefCell;

pub(super) type Ready = Rc<dyn Fn(&mut Workspace, Value, &mut Window, &mut Cx)>;

impl Workspace {
    pub(in crate::shell) fn new_wisp(&mut self, w: &mut Window, cx: &mut Cx) {
        self.new_wisp_with_prompt(String::new(), w, cx);
    }

    pub(in crate::shell) fn new_wisp_with_prompt(
        &mut self,
        initial: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let mut owners = vec![("default".to_owned(), "Default persona".to_owned())];
        owners.extend(self.personas.iter().map(|p| (p.id.clone(), p.name.clone())));
        let sheet = Sheet::new(
            "New background task",
            "Describe when to check and what deserves a ping. You can describe a character, too. Drafting uses one model call. Review the draft or undo an eligible automatic release.",
        )
            .area("Task and optional character", initial, w, cx)
            .choices("Who should handle it?", owners,vec!["default".into()],false)
            .choices("Duration",vec![("standing".into(),"Keep watching".into()),("bounded".into(),"Once".into())],vec!["standing".into()],false);
        self.wisp_prompt(sheet, None, w, cx, |s, v, w, cx| {
            let chat = field(&v, "chat_id");
            if valid(chat) && valid(field(&v, "proposal_id")) {
                s.close_sheet(cx);
                s.hub_open(&format!("/chat/{chat}"), w, cx);
            } else {
                s.sheet_error("Couldn’t open the draft. Try again.", cx);
            }
        });
    }

    pub(in crate::shell) fn wisp_prompt(
        &mut self,
        sheet: Sheet,
        chat: Option<String>,
        w: &mut Window,
        cx: &mut Cx,
        ready: impl Fn(&mut Workspace, Value, &mut Window, &mut Cx) + 'static,
    ) {
        let label = if chat.is_some() {
            "Generate character"
        } else {
            "Draft background task"
        };
        let standalone = chat.is_none();
        let ready: Ready = Rc::new(ready);
        let last = Rc::new(RefCell::new(None::<Value>));
        let zone = jiff::tz::TimeZone::system()
            .iana_name()
            .unwrap_or("UTC")
            .to_owned();
        let epoch = self.account.epoch;
        let sheet = sheet.action(label, move |s, fields, w, cx| {
            if s.account.epoch != epoch {
                return Err("Account changed. Reopen this form.".into());
            }
            let prompt = fields[0].trim();
            if prompt.is_empty() || prompt.chars().count() > 4000 {
                return Err("Write a description of up to 4,000 characters.".into());
            }
            let owner = fields
                .get(1)
                .filter(|v| v.as_str() != "default" && !v.is_empty());
            let mut body = json!({
                "prompt":prompt,"timezone":zone,"persona_id":owner,"character_for_chat_id":chat
            });
            if chat.is_none() {
                body["one_shot"] = json!(fields.get(2).is_some_and(|v| v == "bounded"));
                body["undo_supported"] = json!(true);
            }
            // Retrying a lost HTTP response must not bill twice. A terminal
            // model failure or changed input is a new generation.
            if let Some(prev) = last.borrow().as_ref().filter(|p| {
                p["one_shot"] == body["one_shot"]
                    && p["prompt"] == body["prompt"]
                    && p["persona_id"] == body["persona_id"]
            }) {
                body["request_key"] = prev["request_key"].clone();
            } else {
                body["request_key"] = json!(uuid::Uuid::new_v4().to_string());
            }
            *last.borrow_mut() = Some(body.clone());
            let (ready, last) = (ready.clone(), last.clone());
            s.sheet_request(
                Method::POST,
                "/api/v1/persona-tasks/draft".into(),
                Some(body),
                w,
                cx,
                move |s, v, w, cx| {
                    s.wisp_result(v, epoch, 30, last, ready, w, cx);
                },
            );
            Ok(())
        });
        let sheet = if standalone {
            sheet.action("Edit by hand",move |s,fields,w,cx|{
                if epoch!=s.account.epoch{return Err("Account changed. Reopen this form.".into());}
                let once=fields.get(2).is_some_and(|v|v=="bounded");
                let owner=fields.get(1).filter(|v|v.as_str()!="default").cloned();
                let name=if once {"Check once · $1 total"}else{"Keep watching · $2 per week"};
                let mut manual=Sheet::new(name,"Release queues the first check. Direct host access permits files and tools outside the sandbox on every check.")
                    .area("Instructions",fields[0].clone(),w,cx)
                    .line("Notify me when","",w,cx);
                if !once {
                    manual=manual.line("Check every (minutes, minimum 5)","60",w,cx);
                }
                manual = placement::controls(manual, &Value::Null, Some(false), w, cx);
                s.show_sheet(manual.action("Release background task",move|s,values,w,cx|{
                    if epoch!=s.account.epoch{return Err("Account changed. Reopen this form.".into());}
                    let prompt=values[0].trim();
                    let policy=values[1].trim();
                    if prompt.is_empty()||policy.is_empty(){return Err("Add instructions and a notification rule.".into());}
                    let mut goal=json!({"title":prompt.chars().take(72).collect::<String>(),"original_prompt":prompt,"notify_policy":policy,"lifetime":if once{"bounded"}else{"standing"}});
                    if !once {
                        let seconds=values[2].trim().parse::<i32>().ok().and_then(|n|n.checked_mul(60)).filter(|n|*n>=300).ok_or("Enter an interval of at least 5 minutes.")?;
                        goal["wake_sources"]=json!([{"kind":"interval","interval_sec":seconds}]);
                    }
                    let i=if once{2}else{3};
                    let host=values[i+2]=="host";
                    goal["placement"]=placement::policy(&values[i],&values[i+1],host)?;
                    goal["allow_host"]=json!(host);
                    s.sheet_request(Method::POST,"/api/v1/persona-tasks".into(),Some(json!({"goal":goal,"persona_id":owner})),w,cx,|s,_,w,cx|{
                        s.close_sheet(cx);
                        s.hub_open("/tasks",w,cx);
                    });
                    Ok(())
                }),w,cx);
                Ok(())
            })
        } else {
            sheet
        };
        self.show_sheet(sheet, w, cx);
    }

    pub(super) fn wisp_undo(&mut self, draft: Value, ready: Ready, w: &mut Window, cx: &mut Cx) {
        if !w.is_window_active() {
            ready(self, draft, w, cx);
            return;
        }
        let epoch = self.account.epoch;
        let path = format!(
            "/api/v1/persona-tasks/drafts/{}/release",
            field(&draft, "id")
        );
        let cancel_path = path.clone();
        let review = ready.clone();
        let sheet = Sheet::new(
            "Releasing in 10 seconds",
            format!(
                "{} · Read only. Undo keeps this draft for review.",
                field(&draft, "title")
            ),
        )
        .on_cancel("Undo", move |s, w, cx| {
            if epoch != s.account.epoch {
                return;
            }
            s.request(
                Method::POST,
                cancel_path,
                Some(json!({"undo":true})),
                w,
                cx,
                |_, _, _, _| {},
            );
            review(s, draft, w, cx);
        });
        let pending = sheet.token.clone();
        self.show_sheet(sheet, w, cx);
        // Undo must be available for the entire countdown, even if focus returns before expiry.
        let visible = pending.clone();
        let activation = cx.observe_window_activation(w, move |s, w, cx| {
            if !w.is_window_active()
                && s.hub
                    .tools
                    .sheet
                    .as_ref()
                    .is_some_and(|sh| Rc::ptr_eq(&sh.token, &visible))
            {
                s.dismiss_sheet(w, cx);
            }
        });
        cx.spawn_in(w, async move |weak, cx| {
            let _activation = activation;
            cx.background_executor()
                .timer(std::time::Duration::from_secs(10))
                .await;
            let _ = weak.update_in(cx, |s, w, cx| {
                if epoch != s.account.epoch
                    || !s
                        .hub
                        .tools
                        .sheet
                        .as_ref()
                        .is_some_and(|v| Rc::ptr_eq(&v.token, &pending))
                {
                    return;
                }
                if !w.is_window_active() {
                    s.dismiss_sheet(w, cx);
                    return;
                }
                // The decision is in flight. Never expose an Undo that can no longer win.
                s.show_sheet(
                    Sheet::new(
                        "Releasing background task",
                        "Checking permissions and the reviewed contract…",
                    ),
                    w,
                    cx,
                );
                s.sheet_request(
                    Method::POST,
                    path,
                    Some(json!({"undo":false})),
                    w,
                    cx,
                    move |s, v, w, cx| ready(s, v, w, cx),
                );
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn wisp_result(
        &mut self,
        v: Value,
        epoch: u64,
        left: u8,
        last: Rc<RefCell<Option<Value>>>,
        ready: Ready,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if epoch != self.account.epoch {
            return;
        }
        let id = string(&v, "id");
        match field(&v, "status") {
            "ready"
                if v["undo_available"] == true && valid(&id) && valid(field(&v, "proposal_id")) =>
            {
                self.wisp_undo(v, ready, w, cx);
            }
            "ready" => ready(self, v, w, cx),
            "pending" if left > 0 && valid(&id) => {
                let Some(sh) = self.hub.tools.sheet.as_mut() else {
                    return;
                };
                sh.busy = true;
                let pending_sheet = sh.token.clone();
                cx.spawn_in(w, async move |weak, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    let _ = weak.update_in(cx, |s, w, cx| {
                        if s.account.epoch != epoch {
                            return;
                        }
                        let Some(sh) = s
                            .hub
                            .tools
                            .sheet
                            .as_mut()
                            .filter(|sh| Rc::ptr_eq(&sh.token, &pending_sheet))
                        else {
                            return;
                        };
                        sh.busy = false;
                        s.sheet_request(
                            Method::GET,
                            format!("/api/v1/persona-tasks/drafts/{id}"),
                            None,
                            w,
                            cx,
                            move |s, v, w, cx| {
                                s.wisp_result(v, epoch, left - 1, last, ready, w, cx);
                            },
                        );
                    });
                })
                .detach();
            }
            "expired" | "failed" => {
                last.borrow_mut().take();
                self.sheet_error("Couldn’t finish this draft. Check the model or edit the description and try again.",cx);
            }
            _ => self.sheet_error("Couldn’t check the draft. Try again to reconnect.", cx),
        }
    }
}
