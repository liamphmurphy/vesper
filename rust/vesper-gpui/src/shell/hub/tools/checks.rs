//! Only enabled in the snapshot executable and launched with demo.py's temporary account.
use super::*;
impl Workspace {
    fn fill_form(&mut self, fields: &[(&str, &str)], w: &mut Window, cx: &mut Cx) {
        for &(name, text) in fields {
            let (_, editor) = self
                .hub
                .tools
                .form
                .as_ref()
                .unwrap()
                .fields
                .iter()
                .find(|f| f.0 == name)
                .expect("form field");
            match editor {
                Editor::Area(e) => e.update(cx, |s, cx| s.set_value(text, w, cx)),
                Editor::Line(e) => e.update(cx, |s, cx| s.set_value(text, w, cx)),
            }
        }
        self.submit_form(w, cx);
        assert!(self.hub.busy, "Form did not submit")
    }
    pub(in crate::shell) fn engineering_check(&self, w: &Window, cx: &mut Cx) {
        cx.spawn_in(w, async move |this, cx| {
            let mut step = 0;
            for _ in 0..520 {
                cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
                if this
                    .update_in(cx, |s, w, cx| {
                        let h = &s.hub;
                        if h.busy || !h.pending.is_empty() {
                            return false;
                        }
                        assert!(h.failed.is_empty(), "Read failures at step {step}: {:?}", h.failed);
                        assert!(h.notice.as_deref().is_none_or(|v| v == "Saved"), "Request failed at step {step}: {:?}", h.notice);
                        match step {
                            0 => s.hub_open("/workflows", w, cx),
                            1 => s.flow_form(None, w, cx),
                            2 => s.fill_form(&[("Name", "Release review")], w, cx),
                            3 | 5 => {
                                let f = h.rows("Automation", "workflows").iter().find(|f| f["name"] == "Release review").unwrap().clone();
                                let (parent, kind, id) = if step == 3 { ("trigger", "agent", "check") } else { ("check", "chat", "deliver") };
                                s.hub.tools.flow.node = parent.into();
                                s.edit_node(&f, json!({"id":id,"type":kind,"title":id,"config":{}}), true, w, cx)
                            }
                            4 => s.fill_form(&[("Prompt", "Review release readiness")], w, cx),
                            6 => s.fill_form(&[], w, cx),
                            7 => {
                                let f = h.rows("Automation", "workflows").iter().find(|f| f["name"] == "Release review").unwrap();
                                assert!(array(f, "issues").is_empty(), "{:?}", f["issues"]);
                                assert_eq!(array(&f["draft"], "edges").len(), 2);
                                s.hub_write(Method::POST, format!("workflows/{}/publish", field(f, "id")), None, w, cx)
                            }
                            8 => {
                                assert!(
                                    h.rows("Automation", "workflows")
                                        .iter()
                                        .any(|v| v["name"] == "Release review" && n(v, "published_version") == 1)
                                );
                                s.hub_open("/prs", w, cx)
                            }
                            9 => {
                                assert_eq!(h.data("Pull requests")["configured"], false);
                                s.hub_open("/war-room", w, cx)
                            }
                            10 => s.decision(Value::Null, w, cx),
                            11 => s.fill_form(&[("Title", "Gate decision"), ("Decision", "Use an isolated test server.")], w, cx),
                            12 => {
                                assert!(h.rows("Ledger", "decisions").iter().any(|v| v["title"] == "Gate decision"));
                                s.hub_open("/settings/personas", w, cx)
                            }
                            13 => s.resource_form("personas", Value::Null, w, cx),
                            14 => s.fill_form(&[("Name", "Release editor")], w, cx),
                            15 => {
                                assert!(s.personas.iter().any(|p| p.name == "Release editor"));
                                s.settings_page("prompt-templates", w, cx)
                            }
                            16 => s.resource_form("prompt-templates", Value::Null, w, cx),
                            17 => s.fill_form(&[("Title", "Inspect"), ("Slash command", "inspect"), ("Prompt", "Review the files")], w, cx),
                            18 => assert!(h.rows("Templates", "templates").iter().any(|v| v["slug"] == "inspect")),
                            i if i - 19 < settings::PANES.len() => s.settings_page(settings::PANES[i - 19].0, w, cx),
                            _ => {
                                println!("Checked workflow graph, publication, queue, decision ledger, persona, template and all settings pages");
                                cx.quit();
                                return true;
                            }
                        }
                        println!("Completed Engineering check {step}");
                        step += 1;
                        cx.notify();
                        false
                    })
                    .unwrap()
                {
                    return;
                }
            }
            panic!("Engineering checks stalled at step {step}")
        })
        .detach()
    }
}
