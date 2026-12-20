use super::*;
use vesper_client_chat::chat::composer_commands::*;

impl Workspace {
    pub(in crate::shell) fn linked_chat(
        &mut self,
        persona: Option<&str>,
        temporary: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let choice = if let Some(id) = persona {
            let Some(p) = self
                .personas
                .iter()
                .find(|p| p.id == id && !self.hidden_personas.contains(&p.id))
            else {
                self.desktop.warning =
                    Some("This persona is unavailable. Choose a persona before starting the chat.");
                cx.notify();
                return false;
            };
            Some(Choice::Persona(Some(p.id.clone()), p.name.clone()))
        } else {
            None
        };
        self.open_chat(w, cx);
        let i = self.nav.current();
        self.pages[i].options.temporary = temporary;
        if let Some(choice) = choice {
            self.pick(i, &choice, w, cx);
        } else if temporary {
            self.pages[i].refresh_preparation();
        }
        true
    }

    // Return a message only for actual sends. A command must never leak into
    // a normal turn just because the completion popup has been dismissed.
    pub(in crate::shell) fn command_body(
        &mut self,
        i: usize,
        draft: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let Some(cmd) = cc_chat_composer_parse_command(draft.clone()) else {
            return Some(cc_chat_composer_literal_body(draft));
        };
        let name = cmd.name.as_str();
        let Some(spec) = cc_chat_composer_slash_commands()
            .into_iter()
            .find(|c| c.name == name)
        else {
            return Some(draft);
        };
        let arg = cmd.arg.trim();
        let d = &mut self.pages[i];
        if d.mutating || d.deleted || d.archived || d.editing || d.pasting != 0 {
            return None;
        }
        if (spec.args.is_some() && !spec.optional_arg && arg.is_empty())
            || (spec.args.is_none() && !arg.is_empty())
        {
            d.notice = Some(format!("/{name} · {}", spec.hint));
            return None;
        }
        let running = d.session.as_ref().is_some_and(|s| s.busy) || d.extra["state"] == "running";
        let existing = d.existing.is_some();
        match name {
            "model" | "effort" => {
                if !self.apply_model_command(i, name, arg) {
                    self.pages[i].notice =
                        Some(format!("Choose an available {name} from the model menu."));
                    return None;
                }
            }
            "persona" => {
                let matches = self
                    .personas
                    .iter()
                    .filter(|p| p.id == arg || p.name.eq_ignore_ascii_case(arg))
                    .collect::<Vec<_>>();
                let [p] = matches.as_slice() else {
                    self.pages[i].notice =
                        Some("Choose a matching persona from the Persona menu.".into());
                    return None;
                };
                let id = p.id.clone();
                if !self.linked_chat(Some(&id), false, w, cx) {
                    return None;
                }
            }
            "new" | "temp" => {
                if !self.linked_chat(None, name == "temp", w, cx) {
                    return None;
                }
            }
            "outline" if existing => self.inspect_chat(false, w, cx),
            "memory" => self.hub_open("/memory", w, cx),
            "schedule" if arg.is_empty() => self.hub_open("/scheduled", w, cx),
            "design" => return Some(cc_chat_composer_design_request(arg.into())),
            "compact" if existing && arg.is_empty() => d.prompt = Some(actions::Prompt::Compact),
            "queue" | "steer" if !running => return Some(arg.into()),
            "stop" | "queue" | "steer" | "aside" if existing => {
                let action = match name {
                    "queue" => "followups",
                    "steer" => "steer",
                    "stop" => "cancel",
                    _ => "asides",
                };
                self.intervene_with(i, action, Some(arg.into()), w, cx);
                return None;
            }
            "aside" | "outline" | "stop" | "compact" if !existing => {
                d.notice = Some(format!("/{name} requires an existing conversation."));
                return None;
            }
            _ => {
                d.notice = Some(format!(
                    "/{name} is unavailable here. Use //{name} to send it as text."
                ));
                return None;
            }
        }
        self.pages[i]
            .editor
            .update(cx, |s, cx| s.set_value("", w, cx));
        None
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn busy_commands_call_the_correct_endpoint_without_the_command_prefix(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, requests) = cx.update(|cx| crate::live::review_fixture(cx, serde_json::json!({})));
    let mut view = None;
    let handle = cx.open_window(size(px(1060.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, _| {
            s.client = Some(client);
            s.models = serde_json::json!([{"harness":"fixture","capabilities":{"steer":true}}]);
            s.pages[0].current_harness = Some("fixture".into());
            s.pages[0].existing = Some("test".into());
            s.pages[0].session = Some(Session::fixture());
            s.pages[0].session.as_mut().unwrap().busy = true;
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    for (command, path) in [
        ("aside", "asides"),
        ("steer", "steer"),
        ("queue", "followups"),
    ] {
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.pages[0]
                    .editor
                    .update(cx, |e, cx| e.set_value(format!("/{command} sample"), w, cx));
                s.send(w, cx);
            })
        });
        ui.run_until_parked();
        let (actual, body) = requests.try_recv().unwrap();
        assert_eq!(actual, format!("/api/v1/chats/test/{path}"));
        assert_eq!(body["body"], "sample");
    }
}
