//! Pending chat permissions. Only a user action can initiate a decision.
use super::*;
use std::{rc::Rc, time::Duration};
use vesper_transport::Method;

mod requests;
mod ui;
use requests::{Card, Choice, KINDS, Kind};

#[derive(Default)]
pub(super) struct Permissions {
    #[cfg(feature = "snapshots")]
    example: bool,
    chat: String,
    epoch: Rc<()>,
    rows: [Vec<Value>; KINDS.len()],
    disclosed: std::collections::HashSet<String>,
    /// The request open for review; the others wait in the queue row under it.
    focus: Option<String>,
    remaining: usize,
    dirty: bool,
    deciding: bool,
    failures: [Option<&'static str>; KINDS.len()],
    retried: bool,
    error: Option<String>,
}

impl Permissions {
    #[cfg(feature = "snapshots")]
    pub(super) fn command_sample(&mut self) {
        self.example = true;
        self.chat = "review".into();
        // A host approval with everything the server can attach, and a second
        // request waiting behind it, so captures show the card at its fullest.
        self.rows[Kind::Tool as usize] = vec![
            serde_json::json!({
                "id":"tests","chat_id":"review","state":"pending","agent":{"name":"Judy"},"scope":"Vesper repository",
                "action_summary":"Run the desktop tests","risk_summary":"The tests can write build files on your Mac.",
                "action_detail":{"command":"cargo test --manifest-path rust/vesper-gpui/Cargo.toml --lib"},
                "allow_in_chat_label":"cargo test",
                "agent_note":"Confirm the permission card change before committing.",
                "explanation_state":"ready","explanation_model":"claude-haiku",
                "explanation":"Builds the desktop app and runs its unit tests. It writes build output under the repository's target directory.",
                "classifier_verdict":"escalate","classifier_model":"claude-haiku",
                "classifier_reason":"Runs project build scripts that can execute arbitrary code.",
                "created_at":"2026-12-16T18:30:00Z"
            }),
            serde_json::json!({
                "id":"install","chat_id":"review","state":"pending","agent":{"name":"Judy"},"scope":"Vesper repository",
                "action_summary":"Install on your Mac: brew install jq","risk_summary":"Installs software on your Mac.",
                "action_detail":{"command":"brew install jq"},"command_kind":"install",
                "created_at":"2026-12-16T18:31:00Z"
            }),
        ];
    }
    pub(super) fn needs_attention(&self) -> bool {
        self.failures.iter().any(Option::is_some)
            || self.error.is_some()
            || self.deciding
            || self.rows.iter().any(|r| !r.is_empty())
    }
    fn contains(&self, card: &Card, execution: &Value) -> bool {
        self.rows[card.kind as usize].contains(&card.data)
            && (card.kind != Kind::Tool || card.execution == *execution)
    }
}

impl Workspace {
    fn permission_current(&self, i: usize, epoch: &Rc<()>) -> bool {
        self.client.is_some()
            && self.pages.get(i).is_some_and(|d| {
                !d.deleted
                    && d.existing.as_ref() == Some(&d.permissions.chat)
                    && Rc::ptr_eq(epoch, &d.permissions.epoch)
            })
    }

    pub(super) fn sync_permissions(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.pages[i];
        let Some(chat) = d
            .existing
            .clone()
            .filter(|id| requests::valid(id) && !d.deleted && self.client.is_some())
        else {
            d.permissions = Permissions::default();
            return;
        };
        let p = &mut d.permissions;
        if p.chat != chat {
            *p = Permissions {
                chat: chat.clone(),
                ..Default::default()
            };
        }
        // Coalesce lifecycle events during a read. A mutation always ends in a fresh read.
        if p.remaining != 0 || p.deciding {
            p.dirty = true;
            return;
        }
        p.epoch = Rc::new(());
        p.dirty = false;
        // Retain failures until their replacement reads complete, including while voice is paused.
        p.remaining = KINDS.len();
        let epoch = p.epoch.clone();
        for kind in KINDS {
            let epoch = epoch.clone();
            self.request(
                Method::GET,
                kind.list(&chat),
                None,
                w,
                cx,
                move |this, result, w, cx| {
                    if !this.permission_current(i, &epoch) {
                        return;
                    }
                    let d = &mut this.pages[i];
                    let p = &mut d.permissions;
                    p.remaining -= 1;
                    if !p.dirty {
                        let rows = result
                            .and_then(|v| kind.pending(&p.chat, v).ok_or("Unexpected response"));
                        p.failures[kind as usize] = rows.as_ref().err().copied();
                        #[cfg(target_os = "linux")]
                        if !w.is_window_active()
                            && p.rows[kind as usize].is_empty()
                            && rows.as_ref().is_ok_and(|r| !r.is_empty())
                        {
                            linux::notify(&p.chat, "A conversation needs your approval.", cx);
                        }
                        let rows = rows.unwrap_or_default();
                        // The execution view names the backend of the chat's current
                        // run, which the read when the chat opened can predate. Which
                        // grants a tool approval offers depends on it, so re-read it
                        // for every approval this card hasn't shown yet.
                        let unseen = kind == Kind::Tool
                            && rows.iter().any(|row| {
                                !p.rows[kind as usize]
                                    .iter()
                                    .any(|old| old["id"] == row["id"])
                            });
                        p.rows[kind as usize] = rows;
                        if unseen {
                            this.refresh_execution(i, w, cx);
                        }
                    }
                    let d = &mut this.pages[i];
                    let p = &mut d.permissions;
                    if p.remaining != 0 {
                        return;
                    }
                    let failed = p.failures.iter().any(Option::is_some);
                    if p.dirty {
                        this.sync_permissions(i, w, cx);
                    } else if failed && !p.retried {
                        // Retry reads once even when a turn has finished. Never replay decisions.
                        p.retried = true;
                        this.wait_for_permissions(i, epoch, 1, true, w, cx);
                    } else {
                        p.retried = failed;
                        if d.session.as_ref().is_some_and(|s| s.busy) {
                            let slow = failed || p.rows.iter().any(|r| !r.is_empty());
                            this.wait_for_permissions(
                                i,
                                epoch,
                                if slow { 8 } else { 3 },
                                false,
                                w,
                                cx,
                            );
                        }
                    }
                },
            );
        }
    }

    fn wait_for_permissions(
        &self,
        i: usize,
        epoch: Rc<()>,
        mut seconds: u64,
        retry: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(w, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(seconds))
                    .await;
                let again = this.update_in(cx, |this, w, cx| {
                    if !this.permission_current(i, &epoch)
                        || (!retry && !this.pages[i].session.as_ref().is_some_and(|s| s.busy))
                    {
                        return false;
                    }
                    if !retry && (this.visible_chat() != i || !w.is_window_active()) {
                        return true;
                    }
                    this.sync_permissions(i, w, cx);
                    false
                });
                if !matches!(again, Ok(true)) {
                    break;
                }
                seconds = 4;
            }
        })
        .detach();
    }

    fn choose_permission(
        &mut self,
        i: usize,
        card: Rc<Card>,
        choice: Choice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.visible_chat() != i {
            return;
        }
        let d = &mut self.pages[i];
        let p = &mut d.permissions;
        if self.client.is_none()
            || d.deleted
            || d.archived
            || d.existing.as_ref() != Some(&p.chat)
            || p.deciding
            || p.dirty
            || !p.contains(&card, &d.execution)
            || card.post(&p.chat, choice).is_none()
        {
            return;
        }
        // Invalidate every outstanding list response and timer before prompting.
        p.epoch = Rc::new(());
        p.remaining = 0;
        p.deciding = true;
        p.error = None;
        let epoch = p.epoch.clone();
        cx.notify();
        if choice == Choice::Deny {
            self.send_permission(i, card, choice, w, cx);
            return;
        }
        let answer = w.prompt(
            PromptLevel::Warning,
            &card.question(choice),
            Some(&card.confirmation(choice, &d.speaker(self.account.demo))),
            &["Cancel", card.grant(choice)],
            cx,
        );
        #[cfg(target_os = "macos")]
        let desktop = (card.kind == Kind::Connector
            && card.data["connector_kind"] == "desktop_stdio")
            || match card.kind {
                Kind::Execution => self.requires_touch("run_approvals"),
                Kind::Connector => self.requires_touch("connector_approvals"),
                Kind::Secret => self.requires_touch("secret_approvals"),
                Kind::Tool => false, // also available through Mission Control, checked on submission
            };
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = matches!(answer.await, Ok(1));
            #[cfg(target_os = "macos")]
            let authorized = !confirmed
                || !desktop
                || cx
                    .background_executor()
                    .spawn(async { authenticate_device() })
                    .await;
            let _ = this.update_in(cx, |this, w, cx| {
                if !this.permission_current(i, &epoch) {
                    return;
                }
                #[cfg(target_os = "macos")]
                if !authorized {
                    this.finish_permission(
                        i,
                        Some("Mac authentication was not confirmed.".into()),
                        w,
                        cx,
                    );
                    return;
                }
                if !confirmed || !this.can_grant(i, &card) {
                    this.finish_permission(i, None, w, cx);
                    return;
                }
                // Compare the entire reviewed record, including arguments and scope.
                let path = card.kind.list(&this.pages[i].permissions.chat);
                this.request(
                    Method::GET,
                    path,
                    None,
                    w,
                    cx,
                    move |this, result, w, cx| {
                        if !this.permission_current(i, &epoch) {
                            return;
                        }
                        let p = &this.pages[i].permissions;
                        let fresh = result.ok().and_then(|v| card.kind.pending(&p.chat, v));
                        if this.can_grant(i, &card)
                            && fresh.is_some_and(|rows| {
                                rows.contains(&card.data)
                                    && (choice != Choice::AllInChat
                                        || rows == p.rows[Kind::Tool as usize])
                            })
                        {
                            this.send_permission(i, card, choice, w, cx);
                        } else {
                            this.finish_permission(
                                i,
                                Some(
                                    "Could not verify the same pending request. No access granted."
                                        .into(),
                                ),
                                w,
                                cx,
                            );
                        }
                    },
                );
            });
        })
        .detach();
    }

    // Deliberately not gated on window focus: the confirmation sheet holds key
    // status when it answers, so the chat window is not yet active here.
    fn can_grant(&self, i: usize, card: &Card) -> bool {
        let d = &self.pages[i];
        self.visible_chat() == i
            && !d.archived
            && !d.permissions.dirty
            && d.permissions.contains(card, &d.execution)
    }

    fn send_permission(
        &mut self,
        i: usize,
        card: Rc<Card>,
        choice: Choice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = &self.pages[i].permissions;
        let Some((path, body)) = card.post(&p.chat, choice) else {
            self.finish_permission(i, Some("Invalid approval request.".into()), w, cx);
            return;
        };
        let epoch = p.epoch.clone();
        self.request(
            Method::POST,
            path,
            body,
            w,
            cx,
            move |this, result, w, cx| {
                if !this.permission_current(i, &epoch) {
                    return;
                }
                // A timeout can mean the server already applied the choice. Never replay it.
                this.pages[i].permissions.rows[card.kind as usize].clear();
                if result.is_ok() {
                    if matches!(card.kind, Kind::Execution | Kind::Tool) {
                        this.refresh_context(i, w, cx);
                    }
                    if let Some(s) = &mut this.pages[i].session {
                        s.submit(crate::live::Intent::Refresh);
                    }
                }
                this.finish_permission(
                    i,
                    result.err().map(|e| format!("Decision unconfirmed. {e}")),
                    w,
                    cx,
                );
            },
        );
    }

    fn refresh_execution(&self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.pages[i].existing.clone() else {
            return;
        };
        let path = format!("/api/v1/chats/{chat}/execution");
        self.request_background(
            Method::GET,
            path,
            None,
            w,
            cx,
            move |this, result, _, cx| {
                let d = &mut this.pages[i];
                // A grant compares the execution the person reviewed, so never swap
                // it under an open confirmation; the decision re-reads it afterwards.
                if d.deleted || d.existing.as_ref() != Some(&chat) || d.permissions.deciding {
                    return;
                }
                if let Ok(execution) = result {
                    d.execution = execution;
                    cx.notify();
                }
            },
        );
    }

    fn finish_permission(
        &mut self,
        i: usize,
        error: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = &mut self.pages[i].permissions;
        p.deciding = false;
        p.error = error;
        self.sync_permissions(i, w, cx);
        cx.notify();
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    use serde_json::json;

    /// On macOS the confirmation sheet becomes the key window and answers before
    /// the chat window regains key status, so a confirmed host install must
    /// still be sent.
    #[gpui::test]
    fn confirmed_host_install_posts_while_the_sheet_holds_focus(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut requests = None;
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let (client, rx) = crate::live::review_fixture_with(cx, |path| {
                if path == "/api/v1/chats/review/tool-approvals" {
                    return json!({"approvals":[{
                        "id":"t","chat_id":"review","state":"pending",
                        "action_summary":"Install on your Mac: brew install jq",
                        "risk_summary":"Installs software on your Mac.",
                        "action_detail":{"command":"brew install jq"},
                        "command_kind":"install"
                    }]});
                }
                json!({"approvals":[],"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[]})
            });
            requests = Some(rx);
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.client = Some(client);
                let d = &mut ws.pages[0];
                d.existing = Some("review".into());
                d.execution = json!({"current_backend":"host"});
                d.page.messages.clear();
                d.items.clear();
                d.meta.clear();
                ws.sync_permissions(0, w, cx);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let requests = requests.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        visual.update(|w, _| w.activate_window());
        visual.run_until_parked();
        let bounds = visual
            .debug_bounds("Tool-Once")
            .expect("host install card missing");
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.has_pending_prompt());
        visual.deactivate_window();
        visual.simulate_prompt_answer("Allow once");
        visual.run_until_parked();
        assert_eq!(
            requests.try_recv().ok(),
            Some(("/api/v1/approvals/t/approve".into(), Value::Null))
        );
    }

    /// The chat's execution view names the backend of its *current run*, so one
    /// read when the chat opened predates the host turn that raised the approval.
    /// The broader grants must be offered on that first approval, not only after
    /// "Allow once" happens to refresh the execution view.
    #[gpui::test]
    fn first_host_approval_offers_broader_grants(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let (client, _) = crate::live::review_fixture_with(cx, |path| match path {
                "/api/v1/chats/review/tool-approvals" => json!({"approvals":[{
                    "id":"t","chat_id":"review","state":"pending","scope":"Vesper repository",
                    "action_summary":"Run the desktop tests",
                    "risk_summary":"The tests can write build files on your Mac.",
                    "action_detail":{"command":"cargo test"},
                    "allow_in_chat_label":"cargo test"
                }]}),
                "/api/v1/chats/review/execution" => json!({"current_backend":"host"}),
                _ => json!({"approvals":[],"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[],"canvases":[],"followups":[],"asides":[]}),
            });
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.client = Some(client);
                let d = &mut ws.pages[0];
                d.existing = Some("review".into());
                // Read when the chat opened, before its first host run existed.
                d.execution = json!({"backend":"host"});
                d.page.messages.clear();
                d.items.clear();
                d.meta.clear();
                ws.sync_permissions(0, w, cx);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        visual.update(|w, _| w.activate_window());
        visual.run_until_parked();
        for selector in ["Tool-Deny", "Tool-InChat", "Tool-AllInChat", "Tool-Once"] {
            assert!(
                visual.debug_bounds(selector).is_some(),
                "{selector} missing from the first host approval"
            );
        }
    }

    /// A host approval carries the most context: the machine, risk, flags, an
    /// AI explanation and an Auto review verdict. Its actions must stay inside a
    /// card short enough to sit above the composer, with Details open, and the
    /// other waiting requests must not stack up beneath it.
    #[gpui::test]
    fn host_approval_actions_stay_in_view_with_every_field(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let long_command = "cargo test --manifest-path rust/vesper-gpui/Cargo.toml --features snapshots -- --test-threads 1\ncargo clippy --all-targets --features snapshots -- -D warnings\ncargo fmt --check\nmake lint-gpui";
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            let (client, _) = crate::live::review_fixture_with(cx, move |path| match path {
                "/api/v1/chats/review/tool-approvals" => json!({"approvals":[
                    {
                        "id":"full","chat_id":"review","state":"pending","scope":"Vesper repository",
                        "agent":{"name":"Judy"},"action_summary":"Run the desktop checks",
                        "risk_summary":"The tests can write build files on your Mac.",
                        "action_detail":{"command":long_command,"description":"Run every desktop check before committing"},
                        "allow_in_chat_label":"cargo test",
                        "agent_note":"Run every desktop check before committing the permission card change.",
                        "risk_flags":["outside_project","network"],
                        "explanation_state":"ready","explanation_model":"claude-haiku",
                        "explanation":"Builds the desktop app and runs its tests, then lints and formats the code. It writes build output under the repository's target directory and may download crates.",
                        "classifier_verdict":"escalate","classifier_model":"claude-haiku",
                        "classifier_reason":"Runs project build scripts that can execute arbitrary code.",
                        "created_at":"2026-12-16T18:30:00Z"
                    },
                    {
                        "id":"sudo","chat_id":"review","state":"pending","scope":"Vesper repository",
                        "action_summary":"Install the Xcode command line tools",
                        "risk_summary":"Needs your admin password.",
                        "action_detail":{"command":"sudo xcode-select --install"},
                        "command_kind":"sudo"
                    }
                ]}),
                "/api/v1/chats/review/execution" => json!({
                    "current_backend":"host",
                    "host_node":{"name":"Mac mini","hostname":"Studio","online":true,"os":"macOS"}
                }),
                _ => json!({"approvals":[],"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[],"canvases":[],"followups":[],"asides":[]}),
            });
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.client = Some(client);
                let d = &mut ws.pages[0];
                d.existing = Some("review".into());
                d.execution = json!({"current_backend":"host"});
                d.page.messages.clear();
                d.items.clear();
                d.meta.clear();
                ws.sync_permissions(0, w, cx);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        visual.update(|w, _| w.activate_window());
        visual.run_until_parked();
        let details = visual
            .debug_bounds("Permission-Details")
            .expect("command card has no Details");
        visual.simulate_click(details.center(), Default::default());
        visual.run_until_parked();

        // Anything past the permission area's own bounds is clipped, which is
        // how the actions used to fall out of view behind a scroll.
        let area = visual
            .debug_bounds("Permission-Stack")
            .expect("permission area missing");
        let card = visual
            .debug_bounds("Permission-Card")
            .expect("card missing");
        assert!(
            card.size.height <= px(320.),
            "card grew to {:?} with every field and Details open",
            card.size.height
        );
        for selector in ["Tool-Deny", "Tool-InChat", "Tool-AllInChat", "Tool-Once"] {
            let button = visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} missing"));
            for bounds in [card, area] {
                assert!(
                    bounds.contains(&button.origin) && bounds.contains(&button.bottom_right()),
                    "{selector} at {button:?} is clipped outside {bounds:?}"
                );
            }
        }

        // The sudo request waits in the queue row and opens on Review next.
        let next = visual
            .debug_bounds("Permission-Next")
            .expect("second request is not queued");
        visual.simulate_click(next.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("Tool-InChat").is_none());
        assert!(visual.debug_bounds("Tool-AllInChat").is_none());
        assert!(visual.debug_bounds("Tool-Once").is_some());
    }
}

#[cfg(target_os = "macos")]
pub(super) fn authenticate_device() -> bool {
    // Only launch the signed sibling in a known application bundle. A missing helper,
    // cancellation or launch failure cannot authorize a desktop tool.
    std::env::current_exe()
        .ok()
        .filter(|p| host::managed() || p.ends_with("Vesper GPUI.app/Contents/MacOS/Vesper GPUI"))
        .and_then(|exe| {
            std::process::Command::new(exe.with_file_name("VesperConfirm"))
                .status()
                .ok()
        })
        .is_some_and(|status| status.success())
}

impl Workspace {
    pub(super) fn requires_touch(&self, scope: &str) -> bool {
        let touch = &self.desktop.preferences["touchId"];
        touch["enabled"] == true && touch["scopes"][scope] != false
    }
}
