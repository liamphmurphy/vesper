use super::*;
use std::{cell::RefCell, rc::Rc};

const EXECUTION: &str = "/api/v1/chats/c1/execution";

struct Fixture {
    view: Entity<Workspace>,
    window: AnyWindowHandle,
    ui: VisualTestContext,
    /// What the server stores; `PUT …/execution` answers with it.
    server: Rc<RefCell<Value>>,
    saves: async_channel::Receiver<(String, Value)>,
}

/// A saved, idle chat whose last message is a reply, with `execution` as
/// both the server's and the page's execution settings.
fn open(cx: &mut TestAppContext, width: f32, execution: Value) -> Fixture {
    cx.update(gpui_component::init);
    let server = Rc::new(RefCell::new(execution.clone()));
    let answers = server.clone();
    let mut view = None;
    let mut saves = None;
    let handle = cx.open_window(size(px(width), px(900.)), |w, cx| {
        let (client, requests) = crate::live::review_fixture_with(cx, move |path| {
            if path == EXECUTION {
                answers.borrow().clone()
            } else {
                json!({})
            }
        });
        saves = Some(requests);
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = Some("c1".into());
            d.execution = execution;
            d.meta = vec![
                json!({"id":"u1","role":"user","body_md":"How should we split the release job?","created_at":"2026-12-20T10:00:00Z"}),
                json!({"id":"r1","role":"assistant","body_md":"1. Move the signing step out.\n2. Cache the toolchain.","created_at":"2026-12-20T10:01:00Z","persona":{"name":"Judy"}}),
            ];
            d.items = d
                .meta
                .iter()
                .filter_map(vesper_app_core::api::parse_chat_message)
                .collect();
            d.session = Some(Session::fixture());
            d.rebuild();
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let window: AnyWindowHandle = handle.into();
    let ui = VisualTestContext::from_window(window, cx);
    ui.run_until_parked();
    Fixture {
        view: view.unwrap(),
        window,
        ui,
        server,
        saves: saves.unwrap(),
    }
}

impl Fixture {
    fn click(&mut self, key: &'static str) {
        let rect = self
            .ui
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("Missing {key}"));
        self.ui.simulate_click(rect.center(), Default::default());
        self.ui.run_until_parked();
    }

    fn shows(&mut self, key: &'static str) -> bool {
        self.ui.debug_bounds(key).is_some()
    }

    fn mode(&mut self) -> Option<AgentMode> {
        let view = self.view.clone();
        self.ui
            .read(|cx| view.read(cx).agent_mode(0).map(|(mode, _)| mode))
    }

    /// The execution saves sent so far.
    fn saved(&self) -> Vec<Value> {
        std::iter::from_fn(|| self.saves.try_recv().ok())
            .filter(|(path, _)| path == EXECUTION)
            .map(|(_, body)| body)
            .collect()
    }

    /// Replaces the transcript with `meta`, as a reload from the server does.
    fn set_meta(&mut self, meta: Vec<Value>) {
        let view = self.view.clone();
        self.ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let d = &mut ws.pages[0];
                d.items = meta
                    .iter()
                    .filter_map(vesper_app_core::api::parse_chat_message)
                    .collect();
                d.meta = meta;
                d.rebuild();
                cx.notify();
            })
        });
        self.ui.run_until_parked();
    }

    fn focus_draft(&mut self) {
        let view = self.view.clone();
        self.window
            .update(&mut self.ui, |_, w, cx| {
                view.update(cx, |ws, cx| {
                    ws.pages[0].editor.update(cx, |s, cx| s.focus(w, cx))
                })
            })
            .unwrap();
        self.ui.run_until_parked();
    }
}

#[gpui::test]
fn the_pill_alone_shows_the_chats_mode(cx: &mut TestAppContext) {
    for width in [1280., 760.] {
        for (execution, mode) in [
            (
                json!({"backend":"host","approval_mode":"prompt"}),
                AgentMode::Ask,
            ),
            (
                json!({"backend":"host","approval_mode":"auto"}),
                AgentMode::Auto,
            ),
            (
                json!({"backend":"host","approval_mode":"yolo"}),
                AgentMode::AllowAll,
            ),
            (
                json!({"backend":"host","approval_mode":"yolo","plan_mode":true}),
                AgentMode::Plan,
            ),
            // Off the person's machine the approval setting doesn't apply.
            (
                json!({"backend":"microvm","approval_mode":"yolo"}),
                AgentMode::Ask,
            ),
        ] {
            let mut f = open(cx, width, execution);
            assert_eq!(f.mode(), Some(mode));
            assert!(f.shows("agent-mode"));
            // Switching modes alone offers nothing to execute.
            assert!(!f.shows("execute-plan"), "{mode:?} at {width}");
        }
    }
}

#[gpui::test]
fn a_saved_chat_shows_no_pill_until_its_settings_load(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({}));
    assert!(!f.shows("agent-mode"));
}

impl Fixture {
    /// Turns the page into an unsent draft, in `space` when it has one.
    fn draft(&mut self, space: Option<Value>) {
        let view = self.view.clone();
        self.ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let d = &mut ws.pages[0];
                d.existing = None;
                d.execution = json!({});
                d.meta.clear();
                d.items.clear();
                d.space_id = space
                    .as_ref()
                    .and_then(|s| s["id"].as_str().map(str::to_owned));
                d.rebuild();
                if let Some(space) = space {
                    ws.space_view.seed("space", space);
                }
                cx.notify();
            })
        });
        self.ui.run_until_parked();
    }

    fn draft_choices(&mut self) -> (Option<bool>, Option<String>) {
        let view = self.view.clone();
        self.ui.read(|cx| {
            let o = &view.read(cx).pages[0].options;
            (o.plan, o.approval.clone())
        })
    }
}

#[gpui::test]
fn a_draft_outside_a_space_offers_plan_and_build(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({}));
    f.draft(None);
    // Its chat will run in a microVM, where turns run without asking.
    assert_eq!(f.mode(), Some(AgentMode::Ask));
    f.click("agent-mode");
    f.click("agent-mode-Auto");
    assert_eq!(f.mode(), Some(AgentMode::Ask), "unavailable in a microVM");
    // The menu stays open on an option that can't be chosen.
    f.click("agent-mode-Plan");
    assert_eq!(f.mode(), Some(AgentMode::Plan));
    // Nothing exists to save yet: Plan goes out with the first message.
    assert_eq!(f.draft_choices(), (Some(true), None));
    assert!(f.saved().is_empty());
}

#[gpui::test]
fn a_space_draft_starts_in_the_spaces_mode_and_keeps_what_is_picked(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({}));
    f.draft(Some(
        json!({"id":"s1","default_backend":"host","host_approval_mode":"auto"}),
    ));
    assert!(f.shows("agent-mode"), "the Spaces composer has the pill");
    assert_eq!(f.mode(), Some(AgentMode::Auto));

    f.click("agent-mode");
    f.click("agent-mode-Ask");
    assert_eq!(f.mode(), Some(AgentMode::Ask));
    assert_eq!(f.draft_choices(), (None, Some("prompt".into())));

    // Allow all still asks first, on a draft too.
    f.click("agent-mode");
    f.click("agent-mode-AllowAll");
    assert!(f.ui.has_pending_prompt());
    f.ui.simulate_prompt_answer("Allow all");
    f.ui.run_until_parked();
    assert_eq!(f.mode(), Some(AgentMode::AllowAll));
    assert_eq!(f.draft_choices(), (None, Some("yolo".into())));
    assert!(f.saved().is_empty());
}

#[gpui::test]
fn a_locked_space_draft_runs_in_a_microvm(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({}));
    f.draft(Some(
        json!({"id":"s1","default_backend":"host","host_locked":true,"host_approval_mode":"yolo"}),
    ));
    assert_eq!(f.mode(), Some(AgentMode::Ask));
}

#[gpui::test]
fn choosing_plan_offers_nothing_until_a_plan_is_in(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({"backend":"host","approval_mode":"auto"}));
    *f.server.borrow_mut() = json!({"backend":"host","approval_mode":"auto","plan_mode":true});
    f.click("agent-mode");
    f.click("agent-mode-Plan");
    // Plan leaves the approval setting alone, so execution goes back to Auto.
    assert_eq!(f.saved(), [json!({"plan_mode":true})]);
    assert_eq!(f.mode(), Some(AgentMode::Plan));
    // The last reply was a build step, so there is no plan yet.
    assert!(!f.shows("execute-plan"));

    f.set_meta(vec![
        ask("u1", "How should we split the release job?"),
        reply("r1", "1. Move signing out.", Some(true)),
    ]);
    let card = f.ui.debug_bounds("execute-plan").expect("Execute plan");
    let composer = f.ui.debug_bounds("composer").unwrap();
    assert!(
        card.bottom() < composer.top(),
        "in the chat, not the composer"
    );

    f.click("execute-plan");
    let view = f.view.clone();
    f.ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        let sent = d
            .outgoing
            .as_ref()
            .and_then(|o| o.snapshot(true))
            .expect("a send");
        assert_eq!(sent.draft.text, outgoing::EXECUTE_PLAN_PROMPT);
        assert_eq!(sent.draft.choices.plan, Some(false));
        assert_eq!(d.execution["plan_mode"], false);
    });
    assert_eq!(f.mode(), Some(AgentMode::Auto));
    // Turning Plan off rides on the message; nothing else is saved.
    assert!(f.saved().is_empty());
    assert!(!f.shows("execute-plan"), "gone while it sends");

    // Once the message is in, the plan says it was executed.
    f.set_meta(vec![
        ask("u1", "How should we split the release job?"),
        reply("r1", "1. Move signing out.", Some(true)),
        ask("u2", outgoing::EXECUTE_PLAN_PROMPT),
    ]);
    assert!(!f.shows("execute-plan"));
    assert!(f.shows("plan-executed"));
}

#[gpui::test]
fn execute_plan_waits_for_the_reply(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({"backend":"host","plan_mode":true}));
    f.set_meta(vec![
        ask("u1", "Plan the split."),
        reply("r1", "1. Move signing out.", Some(true)),
    ]);
    assert!(f.shows("execute-plan"));
    let view = f.view.clone();
    f.ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.pages[0].session.as_mut().unwrap().busy = true;
            cx.notify();
        })
    });
    f.ui.run_until_parked();
    assert_eq!(f.mode(), Some(AgentMode::Plan));
    assert!(!f.shows("execute-plan"));
}

#[gpui::test]
fn only_the_latest_whole_plan_can_be_executed(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({"backend":"host","plan_mode":true}));
    // A stopped or failed Plan turn left part of a plan.
    f.set_meta(vec![
        ask("u1", "Plan the split."),
        reply("r1", "1. Move sig", Some(false)),
    ]);
    assert!(f.shows("plan-chip"));
    assert!(!f.shows("execute-plan"));
    // A plan the person moved on from without executing offers nothing.
    f.set_meta(vec![
        ask("u1", "Plan the split."),
        reply("r1", "1. Move signing out.", Some(true)),
        ask("u2", "Thanks, I'll do it myself."),
        reply("r2", "Sounds good.", None),
    ]);
    assert!(!f.shows("execute-plan"));
    assert!(!f.shows("plan-executed"));
    // Notes Vesper adds after a plan don't hide its card.
    f.set_meta(vec![
        ask("u1", "Plan the split."),
        reply("r1", "1. Move signing out.", Some(true)),
        json!({"id":"s1","role":"system","body_md":"Tools changed.","created_at":"2026-12-20T10:02:00Z"}),
    ]);
    assert!(f.shows("execute-plan"));
}

#[gpui::test]
fn a_microvm_chat_offers_plan_and_build_only(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({"backend":"microvm"}));
    f.click("agent-mode");
    for key in [
        "agent-mode-Plan",
        "agent-mode-Ask",
        "agent-mode-Auto",
        "agent-mode-AllowAll",
    ] {
        assert!(f.shows(key), "{key}");
    }
    f.click("agent-mode-Auto");
    f.click("agent-mode-AllowAll");
    assert!(f.saved().is_empty());
    assert!(!f.ui.has_pending_prompt());
    assert_eq!(f.mode(), Some(AgentMode::Ask));

    // ⇧⇥ toggles between Plan and Build, never touching approvals.
    f.focus_draft();
    *f.server.borrow_mut() = json!({"backend":"microvm","plan_mode":true});
    f.ui.simulate_keystrokes("shift-tab");
    assert_eq!(f.saved(), [json!({"plan_mode":true})]);
    assert_eq!(f.mode(), Some(AgentMode::Plan));
    *f.server.borrow_mut() = json!({"backend":"microvm","plan_mode":false});
    f.ui.simulate_keystrokes("shift-tab");
    assert_eq!(f.saved(), [json!({"plan_mode":false})]);
    assert_eq!(f.mode(), Some(AgentMode::Ask));
}

#[gpui::test]
fn shift_tab_cycles_plan_ask_auto_and_never_reaches_allow_all(cx: &mut TestAppContext) {
    let mut f = open(
        cx,
        1280.,
        json!({"backend":"host","approval_mode":"prompt"}),
    );
    f.focus_draft();
    let mut seen = Vec::new();
    for _ in 0..4 {
        let next = {
            let view = f.view.clone();
            let (mode, host) = f.ui.read(|cx| view.read(cx).agent_mode(0).unwrap());
            cc_agent_mode_next(mode, host)
        };
        let update = cc_agent_mode_update(next, true);
        let mut stored =
            json!({"backend":"host","plan_mode":update.plan_mode,"approval_mode":"prompt"});
        if let Some(approval) = &update.approval_mode {
            stored["approval_mode"] = json!(approval);
        }
        *f.server.borrow_mut() = stored;
        f.ui.simulate_keystrokes("shift-tab");
        assert_eq!(f.saved().len(), 1);
        seen.push(f.mode().unwrap());
    }
    assert_eq!(
        seen,
        [
            AgentMode::Auto,
            AgentMode::Plan,
            AgentMode::Ask,
            AgentMode::Auto
        ]
    );
    // Typing keeps working: ⇧⇥ only swallowed the mode change.
    f.ui.simulate_keystrokes("o k");
    let view = f.view.clone();
    f.ui.read(|cx| assert_eq!(view.read(cx).pages[0].editor.read(cx).value(), "ok"));
}

#[gpui::test]
fn allow_all_waits_for_confirmation(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({"backend":"host","approval_mode":"auto"}));
    f.click("agent-mode");
    f.click("agent-mode-AllowAll");
    assert!(f.ui.has_pending_prompt());
    f.ui.simulate_prompt_answer("Cancel");
    f.ui.run_until_parked();
    assert!(f.saved().is_empty());
    assert_eq!(f.mode(), Some(AgentMode::Auto));

    *f.server.borrow_mut() = json!({"backend":"host","approval_mode":"yolo"});
    f.click("agent-mode");
    f.click("agent-mode-AllowAll");
    f.ui.simulate_prompt_answer("Allow all");
    f.ui.run_until_parked();
    assert_eq!(
        f.saved(),
        [json!({"plan_mode":false,"approval_mode":"yolo"})]
    );
    assert_eq!(f.mode(), Some(AgentMode::AllowAll));
}

fn ask(id: &str, body: &str) -> Value {
    json!({"id":id,"role":"user","body_md":body,"created_at":"2026-12-20T10:00:00Z"})
}

/// A reply; `plan` is `Some(finished)` for one from a Plan turn.
fn reply(id: &str, body: &str, plan: Option<bool>) -> Value {
    let mut m = json!({"id":id,"role":"assistant","body_md":body,"created_at":"2026-12-20T10:01:00Z","persona":{"name":"Judy"}});
    if let Some(finished) = plan {
        m["plan_mode"] = json!(true);
        m["plan_finished"] = json!(finished);
    }
    m
}

#[gpui::test]
fn a_plan_reply_keeps_its_chip_after_plan_mode_is_off(cx: &mut TestAppContext) {
    let mut f = open(cx, 1280., json!({"backend":"host","approval_mode":"auto"}));
    assert!(!f.shows("plan-chip"), "a Build reply has no chip");
    f.set_meta(vec![
        ask("u1", "How should we split the release job?"),
        reply("r1", "1. Move signing out.", Some(true)),
    ]);
    assert_eq!(f.mode(), Some(AgentMode::Auto));
    let chip =
        f.ui.debug_bounds("plan-chip")
            .expect("the Plan reply's chip");
    let composer = f.ui.debug_bounds("composer").unwrap();
    assert!(
        chip.bottom() < composer.top(),
        "on the reply, not the composer"
    );
}

#[gpui::test]
fn follow_ups_amend_one_plan_and_execute_it_as_revised(cx: &mut TestAppContext) {
    use super::super::super::{plan_turns::PlanCard, row::PlanMark};
    let mut f = open(cx, 1280., json!({"backend":"host","plan_mode":true}));
    f.set_meta(vec![
        ask("u0", "Bump the toolchain."),
        reply("r0", "Done.", None),
        ask("u1", "How should we split the release job?"),
        reply(
            "r1",
            "1. Move signing out.\n2. Matrix the builds.",
            Some(true),
        ),
        ask("u2", "Keep macOS out of the matrix."),
        reply("r2", "Updated step 2: Linux only.", Some(true)),
    ]);
    let view = f.view.clone();
    let marks = f.ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        (0..d.meta.len())
            .map(|n| d.plan_mark(n))
            .collect::<Vec<_>>()
    });
    // After a build step a Plan reply starts a plan; the next one amends it.
    assert_eq!(
        marks,
        [
            None,
            None,
            None,
            Some(PlanMark::Plan),
            None,
            Some(PlanMark::FollowUp)
        ]
    );
    // One card, on the amended plan.
    let card = f.ui.debug_bounds("execute-plan").expect("Execute plan");
    let follow_up = f.ui.read(|cx| view.read(cx).pages[0].plan_card(5));
    assert_eq!(follow_up, Some(PlanCard::Ready { updated: true }));
    assert_eq!(f.ui.read(|cx| view.read(cx).pages[0].plan_card(3)), None);

    f.ui.simulate_click(card.center(), Default::default());
    f.ui.run_until_parked();
    f.ui.read(|cx| {
        let sent = view.read(cx).pages[0]
            .outgoing
            .as_ref()
            .and_then(|o| o.snapshot(true))
            .expect("a send");
        assert_eq!(sent.draft.text, outgoing::EXECUTE_REVISED_PLAN_PROMPT);
    });
    let mut meta = f.ui.read(|cx| view.read(cx).pages[0].meta.clone());
    meta.push(ask("u3", outgoing::EXECUTE_REVISED_PLAN_PROMPT));
    f.set_meta(meta);
    assert!(f.shows("plan-executed"));
}
