//! Share the same retry and account handling for errands and replacement art.
use super::*;
use std::cell::RefCell;

type Ready = Rc<dyn Fn(&mut Workspace, Value, &mut Window, &mut Cx)>;

impl Workspace {
    pub(super) fn new_wisp(&mut self, w: &mut Window, cx: &mut Cx) {
        let mut owners = vec![("default".to_owned(), "Default persona".to_owned())];
        owners.extend(self.personas.iter().map(|p| (p.id.clone(), p.name.clone())));
        let sheet = Sheet::new(
            "New Wisp",
            "Describe when to check and what deserves a ping. You can describe a character, too. Drafting uses one model call. Checks start only after you release the Wisp.",
        )
            .area("Errand and optional character","",w,cx)
            .choices("Who should handle it?", owners,vec!["default".into()],false);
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
            "Draft Wisp"
        };
        let ready: Ready = Rc::new(ready);
        let last = Rc::new(RefCell::new(None::<Value>));
        let zone = jiff::tz::TimeZone::system()
            .iana_name()
            .unwrap_or("UTC")
            .to_owned();
        let epoch = self.account.epoch;
        let sheet =
            sheet.action(label, move |s, fields, w, cx| {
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
                // Retrying a lost HTTP response must not bill twice. A terminal
                // model failure or changed input is a new generation.
                if let Some(prev) = last.borrow().as_ref().filter(|p| {
                    p["prompt"] == body["prompt"] && p["persona_id"] == body["persona_id"]
                }) {
                    body["request_key"] = prev["request_key"].clone();
                } else {
                    body["request_key"] = json!(uuid::Uuid::new_v4().to_string());
                }
                *last.borrow_mut() = Some(body.clone());
                let (ready, last) = (ready.clone(), last.clone());
                s.sheet_request(
                    Method::POST,
                    "/api/v1/wisps/draft".into(),
                    Some(body),
                    w,
                    cx,
                    move |s, v, w, cx| {
                        s.wisp_result(v, epoch, 30, last, ready, w, cx);
                    },
                );
                Ok(())
            });
        self.show_sheet(sheet, w, cx);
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
                            format!("/api/v1/wisps/drafts/{id}"),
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
